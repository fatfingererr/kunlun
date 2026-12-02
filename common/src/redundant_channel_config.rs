//! TOML settings loader for `RedundantChannel`.
//!
//! # Schema
//!
//! ```toml
//! [redundant_channel.defaults]
//! slot_count = 2
//! heartbeat_interval_ms = 500
//! heartbeat_timeout_ms = 1500
//! heartbeat_miss_threshold = 3
//! reconnect_backoff_initial_us = 100_000
//! reconnect_backoff_max_us = 10_000_000
//! writer_mpsc_capacity = 512
//! outbox_high_water_bytes = 67_108_864
//! outbox_deadline_ms = 30_000
//! ack_batch_size = 16
//! ack_batch_interval_ms = 5
//! keep_sending_on_seq_desync = true
//! seq_rebase_resend_sent_frames = false
//! seq_rebase_resend_same_link_frames = true
//! seq_rebase_min_interval_ms = 500
//! seq_rebase_max_per_min = 12
//!
//! # Per-channel overrides; fields not listed inherit defaults
//! [redundant_channel.overrides.order_forward]
//! ack_model = "resend"
//! resend_retention_ms = 30_000
//! outbox_deadline_ms = 10_000
//! slot_count = 2
//!
//! [redundant_channel.overrides.account_link]
//! ack_model = "cumulative"
//! slot_count = 1
//!
//! [redundant_channel.overrides.reply_dispatch]
//! ack_model = "cumulative"
//! slot_count = 1
//! ```
//!
//! # Channel labels
//!
//! | Label | Link | Suggested settings |
//! |---|---|---|
//! | `account_link` | K4 dispatch -> account (same host) | cumulative, `slot_count = 1` |
//! | `order_forward` | K5 account -> order (cross-host) | resend, `slot_count = 2` |
//! | `reply_intake` | K6a order -> reply (cross-host) | cumulative, `slot_count = 2` |
//! | `reply_dispatch` | K6b reply -> dispatch (same host) | cumulative, `slot_count = 1` |
//! | `system` | K7/K10 account, reply -> system (same host) | cumulative, `slot_count = 1` |
//!
//! Labels are only lookup keys for overrides; labels not listed in overrides always use defaults.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;

use crate::redundant_channel::{AckModel, RedundantConfig};
use crate::uds_mux_protocol::SHARD_ID_NONE;

// ============================================================
// Process-global settings injection point
// ============================================================
//
// Each service's `main.rs` calls `set_global()` at startup to inject the parsed
// `[redundant_channel]` section here; afterwards any `RedundantChannel` caller
// retrieves the settings via `global_or_default()`. Without injection it falls
// back to the framework defaults.
//
// `OnceLock` semantics: can only be set once, avoiding runtime config
// inconsistency; calling `set_global()` a second time is a silent no-op.

static GLOBAL_REDUNDANT_CONFIG: OnceLock<RedundantChannelTomlRoot> = OnceLock::new();

/// Called once by a service's `main.rs` at startup to inject the parsed
/// `[redundant_channel]` section. Calling it a second time is a silent no-op
/// (OnceLock semantics).
pub fn set_global(root: RedundantChannelTomlRoot) {
    let _ = GLOBAL_REDUNDANT_CONFIG.set(root);
}

/// Get the process-global settings; falls back to the framework defaults if not
/// injected.
///
/// Any `RedundantChannel` caller should get settings through this helper; do not
/// call `RedundantChannelTomlRoot::default()` directly or you will bypass the
/// external config.
pub fn global_or_default() -> RedundantChannelTomlRoot {
    GLOBAL_REDUNDANT_CONFIG.get().cloned().unwrap_or_default()
}

// ============================================================
// TOML structures
// ============================================================

/// Top-level structure of the `[redundant_channel]` section
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RedundantChannelTomlRoot {
    #[serde(default)]
    pub defaults: RedundantChannelDefaultsToml,
    #[serde(default)]
    pub overrides: HashMap<String, RedundantChannelOverrideToml>,
}

/// `[redundant_channel.defaults]`; all fields not explicitly declared in an
/// override are inherited from here
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RedundantChannelDefaultsToml {
    #[serde(default = "default_slot_count")]
    pub slot_count: usize,
    #[serde(default = "default_heartbeat_interval_ms")]
    pub heartbeat_interval_ms: u64,
    #[serde(default = "default_heartbeat_timeout_ms")]
    pub heartbeat_timeout_ms: u64,
    #[serde(default = "default_heartbeat_miss_threshold")]
    pub heartbeat_miss_threshold: u32,
    #[serde(default = "default_reconnect_backoff_initial_us")]
    pub reconnect_backoff_initial_us: u64,
    #[serde(default = "default_reconnect_backoff_max_us")]
    pub reconnect_backoff_max_us: u64,
    #[serde(default = "default_writer_mpsc_capacity")]
    pub writer_mpsc_capacity: usize,
    #[serde(default = "default_outbox_high_water_bytes")]
    pub outbox_high_water_bytes: usize,
    #[serde(default = "default_outbox_deadline_ms")]
    pub outbox_deadline_ms: u64,
    #[serde(default = "default_ack_batch_size")]
    pub ack_batch_size: u32,
    #[serde(default = "default_ack_batch_interval_ms")]
    pub ack_batch_interval_ms: u64,
    /// Whether to rebase and keep sending when the sequence number desyncs from
    /// the peer; see [`crate::redundant_channel::RedundantConfig`]
    #[serde(default = "default_keep_sending_on_seq_desync")]
    pub keep_sending_on_seq_desync: bool,
    /// Whether a rebase unconditionally renumbers and resends even frames that
    /// already went out on the wire
    #[serde(default = "default_seq_rebase_resend_sent_frames")]
    pub seq_rebase_resend_sent_frames: bool,
    /// Whether a rebase resends frames provably unprocessed by the peer on the
    /// same connection
    #[serde(default = "default_seq_rebase_resend_same_link_frames")]
    pub seq_rebase_resend_same_link_frames: bool,
    /// Minimum interval between two rebases (ms)
    #[serde(default = "default_seq_rebase_min_interval_ms")]
    pub seq_rebase_min_interval_ms: u64,
    /// Soft cap on rebase count per rolling minute
    #[serde(default = "default_seq_rebase_max_per_min")]
    pub seq_rebase_max_per_min: u32,
}

impl Default for RedundantChannelDefaultsToml {
    fn default() -> Self {
        Self {
            slot_count: default_slot_count(),
            heartbeat_interval_ms: default_heartbeat_interval_ms(),
            heartbeat_timeout_ms: default_heartbeat_timeout_ms(),
            heartbeat_miss_threshold: default_heartbeat_miss_threshold(),
            reconnect_backoff_initial_us: default_reconnect_backoff_initial_us(),
            reconnect_backoff_max_us: default_reconnect_backoff_max_us(),
            writer_mpsc_capacity: default_writer_mpsc_capacity(),
            outbox_high_water_bytes: default_outbox_high_water_bytes(),
            outbox_deadline_ms: default_outbox_deadline_ms(),
            ack_batch_size: default_ack_batch_size(),
            ack_batch_interval_ms: default_ack_batch_interval_ms(),
            keep_sending_on_seq_desync: default_keep_sending_on_seq_desync(),
            seq_rebase_resend_sent_frames: default_seq_rebase_resend_sent_frames(),
            seq_rebase_resend_same_link_frames: default_seq_rebase_resend_same_link_frames(),
            seq_rebase_min_interval_ms: default_seq_rebase_min_interval_ms(),
            seq_rebase_max_per_min: default_seq_rebase_max_per_min(),
        }
    }
}

/// `[redundant_channel.overrides.<label>]`; all fields optional, unlisted
/// fields inherit defaults
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RedundantChannelOverrideToml {
    /// "cumulative" | "resend" | "fire_and_forget"
    pub ack_model: Option<String>,
    /// Only takes effect for the RESEND model, in ms; defaults to the framework
    /// default 30000 when unset
    pub resend_retention_ms: Option<u64>,
    pub slot_count: Option<usize>,
    pub heartbeat_interval_ms: Option<u64>,
    pub heartbeat_timeout_ms: Option<u64>,
    pub heartbeat_miss_threshold: Option<u32>,
    pub reconnect_backoff_initial_us: Option<u64>,
    pub reconnect_backoff_max_us: Option<u64>,
    pub writer_mpsc_capacity: Option<usize>,
    pub outbox_high_water_bytes: Option<usize>,
    pub outbox_deadline_ms: Option<u64>,
    /// Sharded topology: if > 0, treated as a sharded channel; the caller
    /// creates N RedundantChannels from this value
    pub shards: Option<u16>,
    /// Aligned with shards, the number of slots within a single shard; if both
    /// slot_count and slots_per_shard are set, the caller should honor
    /// slots_per_shard (only meaningful under a sharded topology).
    pub slots_per_shard: Option<usize>,
    pub ack_batch_size: Option<u32>,
    pub ack_batch_interval_ms: Option<u64>,
    /// Per-channel override of desync handling; only differs from defaults when
    /// the downstream endpoint is known to be strictly idempotent
    pub keep_sending_on_seq_desync: Option<bool>,
    pub seq_rebase_resend_sent_frames: Option<bool>,
    pub seq_rebase_resend_same_link_frames: Option<bool>,
    pub seq_rebase_min_interval_ms: Option<u64>,
    pub seq_rebase_max_per_min: Option<u32>,
}

// ============================================================
// Merged structure after resolution
// ============================================================

/// Complete single-channel config after merging defaults + override
#[derive(Debug, Clone)]
pub struct ResolvedRedundantChannelConfig {
    pub label: String,
    pub ack_model: AckModel,
    pub slot_count: usize,
    pub heartbeat_interval_ms: u64,
    pub heartbeat_timeout_ms: u64,
    pub heartbeat_miss_threshold: u32,
    pub reconnect_backoff_initial_us: u64,
    pub reconnect_backoff_max_us: u64,
    pub writer_mpsc_capacity: usize,
    pub outbox_high_water_bytes: usize,
    pub outbox_deadline_ms: u64,
    pub ack_batch_size: u32,
    pub ack_batch_interval_ms: u64,
    pub keep_sending_on_seq_desync: bool,
    pub seq_rebase_resend_sent_frames: bool,
    pub seq_rebase_resend_same_link_frames: bool,
    pub seq_rebase_min_interval_ms: u64,
    pub seq_rebase_max_per_min: u32,
    /// Sharded topology; 0 means no shard, and the caller builds a single
    /// RedundantChannel
    pub shards: u16,
    /// Slot count within a shard; only meaningful when `shards > 0`, otherwise
    /// falls back to slot_count
    pub slots_per_shard: usize,
}

impl ResolvedRedundantChannelConfig {
    /// Convert this config into the framework's `RedundantConfig`.
    ///
    /// `client_role` is ASCII 8B (e.g. "account "), specified by the caller;
    /// `shard_id` of `SHARD_ID_NONE` means no shard, otherwise a value within
    /// 0..shards.
    pub fn to_runtime(&self, client_role: impl Into<String>, shard_id: u16) -> RedundantConfig {
        RedundantConfig {
            channel_label: if shard_id == SHARD_ID_NONE {
                self.label.clone()
            } else {
                format!("{}.shard_{}", self.label, shard_id)
            },
            slot_count: if self.shards > 0 {
                self.slots_per_shard
            } else {
                self.slot_count
            },
            ack_model: self.ack_model.clone(),
            outbox_high_water_bytes: self.outbox_high_water_bytes,
            outbox_deadline_ms: self.outbox_deadline_ms,
            heartbeat_interval_ms: self.heartbeat_interval_ms,
            heartbeat_timeout_ms: self.heartbeat_timeout_ms,
            heartbeat_miss_threshold: self.heartbeat_miss_threshold,
            reconnect_backoff_initial_us: self.reconnect_backoff_initial_us,
            reconnect_backoff_max_us: self.reconnect_backoff_max_us,
            writer_mpsc_capacity: self.writer_mpsc_capacity,
            client_role: client_role.into(),
            shard_id,
            keep_sending_on_seq_desync: self.keep_sending_on_seq_desync,
            seq_rebase_resend_sent_frames: self.seq_rebase_resend_sent_frames,
            seq_rebase_resend_same_link_frames: self.seq_rebase_resend_same_link_frames,
            seq_rebase_min_interval_ms: self.seq_rebase_min_interval_ms,
            seq_rebase_max_per_min: self.seq_rebase_max_per_min,
        }
    }
}

// ============================================================
// Resolution
// ============================================================

impl RedundantChannelTomlRoot {
    /// Get the fully resolved config for the given label; if no override exists,
    /// only defaults are used and the default `Cumulative` is returned
    pub fn resolve(&self, label: &str) -> ResolvedRedundantChannelConfig {
        let d = &self.defaults;
        let o = self.overrides.get(label).cloned().unwrap_or_default();
        let ack_model_str = o.ack_model.unwrap_or_else(|| "cumulative".to_string());
        let ack_model = parse_ack_model(&ack_model_str, o.resend_retention_ms.unwrap_or(30_000));
        ResolvedRedundantChannelConfig {
            label: label.to_string(),
            ack_model,
            slot_count: o.slot_count.unwrap_or(d.slot_count),
            heartbeat_interval_ms: o.heartbeat_interval_ms.unwrap_or(d.heartbeat_interval_ms),
            heartbeat_timeout_ms: o.heartbeat_timeout_ms.unwrap_or(d.heartbeat_timeout_ms),
            heartbeat_miss_threshold: o.heartbeat_miss_threshold.unwrap_or(d.heartbeat_miss_threshold),
            reconnect_backoff_initial_us: o.reconnect_backoff_initial_us.unwrap_or(d.reconnect_backoff_initial_us),
            reconnect_backoff_max_us: o.reconnect_backoff_max_us.unwrap_or(d.reconnect_backoff_max_us),
            writer_mpsc_capacity: o.writer_mpsc_capacity.unwrap_or(d.writer_mpsc_capacity),
            outbox_high_water_bytes: o.outbox_high_water_bytes.unwrap_or(d.outbox_high_water_bytes),
            outbox_deadline_ms: o.outbox_deadline_ms.unwrap_or(d.outbox_deadline_ms),
            ack_batch_size: o.ack_batch_size.unwrap_or(d.ack_batch_size),
            ack_batch_interval_ms: o.ack_batch_interval_ms.unwrap_or(d.ack_batch_interval_ms),
            keep_sending_on_seq_desync: o.keep_sending_on_seq_desync.unwrap_or(d.keep_sending_on_seq_desync),
            seq_rebase_resend_sent_frames: o
                .seq_rebase_resend_sent_frames
                .unwrap_or(d.seq_rebase_resend_sent_frames),
            seq_rebase_resend_same_link_frames: o
                .seq_rebase_resend_same_link_frames
                .unwrap_or(d.seq_rebase_resend_same_link_frames),
            seq_rebase_min_interval_ms: o.seq_rebase_min_interval_ms.unwrap_or(d.seq_rebase_min_interval_ms),
            seq_rebase_max_per_min: o.seq_rebase_max_per_min.unwrap_or(d.seq_rebase_max_per_min),
            shards: o.shards.unwrap_or(0),
            slots_per_shard: o
                .slots_per_shard
                .unwrap_or_else(|| o.slot_count.unwrap_or(d.slot_count)),
        }
    }
}

/// Parse the `[redundant_channel]` section from a full TOML root
#[derive(Debug, Deserialize)]
struct RootWrapper {
    #[serde(default)]
    redundant_channel: RedundantChannelTomlRoot,
}

/// Load from a TOML string; returns an empty config if `[redundant_channel]`
/// is missing
pub fn load_from_toml_str(s: &str) -> Result<RedundantChannelTomlRoot, toml::de::Error> {
    let wrapper: RootWrapper = toml::from_str(s)?;
    Ok(wrapper.redundant_channel)
}

fn parse_ack_model(s: &str, resend_retention_ms: u64) -> AckModel {
    match s.trim().to_ascii_lowercase().as_str() {
        "resend" => AckModel::Resend {
            retention_ms: resend_retention_ms,
        },
        "fire_and_forget" | "fire-and-forget" => AckModel::FireAndForget,
        _ => AckModel::Cumulative,
    }
}

// ============================================================
// Default value helpers
// ============================================================

fn default_slot_count() -> usize {
    2
}
fn default_heartbeat_interval_ms() -> u64 {
    500
}
fn default_heartbeat_timeout_ms() -> u64 {
    1500
}
fn default_heartbeat_miss_threshold() -> u32 {
    3
}
fn default_reconnect_backoff_initial_us() -> u64 {
    100_000
}
fn default_reconnect_backoff_max_us() -> u64 {
    10_000_000
}
fn default_writer_mpsc_capacity() -> usize {
    512
}
fn default_outbox_high_water_bytes() -> usize {
    64 * 1024 * 1024
}
fn default_outbox_deadline_ms() -> u64 {
    30_000
}
fn default_ack_batch_size() -> u32 {
    16
}
fn default_ack_batch_interval_ms() -> u64 {
    5
}
fn default_keep_sending_on_seq_desync() -> bool {
    true
}
fn default_seq_rebase_resend_sent_frames() -> bool {
    false
}
fn default_seq_rebase_resend_same_link_frames() -> bool {
    true
}
fn default_seq_rebase_min_interval_ms() -> u64 {
    500
}
fn default_seq_rebase_max_per_min() -> u32 {
    12
}

// ============================================================
// Unit tests
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_empty_returns_defaults() {
        let root = load_from_toml_str("").unwrap();
        let r = root.resolve("nonexistent");
        assert_eq!(r.slot_count, 2);
        assert_eq!(r.heartbeat_interval_ms, 500);
        assert!(matches!(r.ack_model, AckModel::Cumulative));
        assert_eq!(r.shards, 0);
    }

    #[test]
    fn parse_order_forward_resend_override() {
        let toml_str = r#"
[redundant_channel.defaults]
slot_count = 2

[redundant_channel.overrides.order_forward]
ack_model = "resend"
resend_retention_ms = 30000
outbox_high_water_bytes = 134217728
outbox_deadline_ms = 10000
shards = 4
slots_per_shard = 2
"#;
        let root = load_from_toml_str(toml_str).unwrap();
        let r = root.resolve("order_forward");
        match r.ack_model {
            AckModel::Resend { retention_ms } => assert_eq!(retention_ms, 30_000),
            other => panic!("expected Resend, got {:?}", other),
        }
        assert_eq!(r.outbox_high_water_bytes, 134_217_728);
        assert_eq!(r.outbox_deadline_ms, 10_000);
        assert_eq!(r.shards, 4);
        assert_eq!(r.slots_per_shard, 2);
    }

    #[test]
    fn parse_best_effort_fire_and_forget() {
        let toml_str = r#"
[redundant_channel.overrides.best_effort]
ack_model = "fire_and_forget"
slot_count = 2
"#;
        let root = load_from_toml_str(toml_str).unwrap();
        let r = root.resolve("best_effort");
        assert!(matches!(r.ack_model, AckModel::FireAndForget));
        assert_eq!(r.slot_count, 2);
    }

    #[test]
    fn override_inherits_defaults_when_field_missing() {
        let toml_str = r#"
[redundant_channel.defaults]
heartbeat_interval_ms = 1000
writer_mpsc_capacity = 1024

[redundant_channel.overrides.order_forward]
ack_model = "resend"
"#;
        let root = load_from_toml_str(toml_str).unwrap();
        let r = root.resolve("order_forward");
        // override does not set heartbeat_interval_ms / writer_mpsc_capacity -> use defaults
        assert_eq!(r.heartbeat_interval_ms, 1000);
        assert_eq!(r.writer_mpsc_capacity, 1024);
    }

    #[test]
    fn to_runtime_applies_shard_id_to_label() {
        let toml_str = r#"
[redundant_channel.overrides.account_link]
ack_model = "cumulative"
shards = 4
slots_per_shard = 2
"#;
        let root = load_from_toml_str(toml_str).unwrap();
        let r = root.resolve("account_link");
        let rt = r.to_runtime("dispatch", 2);
        assert_eq!(rt.channel_label, "account_link.shard_2");
        assert_eq!(rt.shard_id, 2);
        assert_eq!(rt.slot_count, 2); // slots_per_shard is used under a sharded topology
    }

    #[test]
    fn to_runtime_uses_shard_id_none_for_unsharded() {
        let toml_str = r#"
[redundant_channel.overrides.reply_dispatch]
ack_model = "cumulative"
slot_count = 3
"#;
        let root = load_from_toml_str(toml_str).unwrap();
        let r = root.resolve("reply_dispatch");
        let rt = r.to_runtime("reply", SHARD_ID_NONE);
        assert_eq!(rt.channel_label, "reply_dispatch");
        assert_eq!(rt.shard_id, SHARD_ID_NONE);
        // non-sharded uses slot_count
        assert_eq!(rt.slot_count, 3);
    }

    #[test]
    fn unknown_ack_model_string_falls_back_to_cumulative() {
        let toml_str = r#"
[redundant_channel.overrides.x]
ack_model = "wibble"
"#;
        let root = load_from_toml_str(toml_str).unwrap();
        let r = root.resolve("x");
        assert!(matches!(r.ack_model, AckModel::Cumulative));
    }

    // ============================================================
    // Process-global injection point tests
    // ============================================================
    //
    // Because `GLOBAL_REDUNDANT_CONFIG` is process-global and cannot be changed
    // once set, there is only one integration test that walks the whole
    // "set_global -> get settings via global_or_default -> resolve the expected
    // values" path; the unset scenario can only be verified in a separate
    // process, so another test verifies via `RedundantChannelTomlRoot::default()`
    // that the fallback behavior equals default(), indirectly proving the
    // correctness of the unset path.

    #[test]
    fn global_or_default_returns_defaults_when_unset_is_same_as_root_default() {
        // Note: this test cannot rely on the OnceLock being empty, because other
        // tests may have set it first. We verify the invariant "the value
        // returned by the fallback path is RedundantChannelTomlRoot::default()",
        // which is equivalent in effect.
        let fallback = RedundantChannelTomlRoot::default();
        let r = fallback.resolve("nonexistent_channel");
        assert_eq!(r.slot_count, 2);
        assert_eq!(r.heartbeat_interval_ms, 500);
        assert!(matches!(r.ack_model, AckModel::Cumulative));
        assert_eq!(r.outbox_high_water_bytes, 64 * 1024 * 1024);
        assert_eq!(r.outbox_deadline_ms, 30_000);
    }

    #[test]
    fn set_global_then_global_or_default_returns_set() {
        // Because the OnceLock is set-once, this test shares the same process
        // with other tests; the values deliberately pick an order-forwarding
        // channel spec distinct from the defaults, so a caller resolving
        // "order_forward" should get 128 MiB / 10 s / Resend.
        let toml_str = r#"
[redundant_channel.defaults]
slot_count = 2

[redundant_channel.overrides.order_forward]
ack_model = "resend"
resend_retention_ms = 30000
outbox_high_water_bytes = 134217728
outbox_deadline_ms = 10000
shards = 4
slots_per_shard = 2

[redundant_channel.overrides.account_link]
ack_model = "cumulative"
shards = 4
slots_per_shard = 2

[redundant_channel.overrides.best_effort]
ack_model = "fire_and_forget"
"#;
        let root = load_from_toml_str(toml_str).unwrap();
        set_global(root);

        // Whether or not other tests set it first, the value here is either the
        // one set this time or one set by a previous test. Here we verify that
        // resolve("order_forward") via global_or_default() produces the expected
        // spec.
        let active = global_or_default();
        let r7 = active.resolve("order_forward");
        match &r7.ack_model {
            AckModel::Resend { retention_ms } => assert_eq!(*retention_ms, 30_000),
            other => panic!("expected Resend for order_forward, got {:?}", other),
        }
        assert_eq!(r7.outbox_high_water_bytes, 134_217_728);
        assert_eq!(r7.outbox_deadline_ms, 10_000);
        assert_eq!(r7.shards, 4);
        assert_eq!(r7.slots_per_shard, 2);

        let r1 = active.resolve("account_link");
        assert!(matches!(r1.ack_model, AckModel::Cumulative));
        assert_eq!(r1.shards, 4);
        assert_eq!(r1.slots_per_shard, 2);

        let r8 = active.resolve("best_effort");
        assert!(matches!(r8.ack_model, AckModel::FireAndForget));
    }

    /// Spec verification: defaults and override behavior of the five
    /// desync-handling keys.
    ///
    /// The defaults are deliberately asymmetric: on desync, **do** keep sending
    /// (`keep_sending_on_seq_desync = true`), and **do** resend frames provably
    /// unprocessed on the same connection
    /// (`seq_rebase_resend_same_link_frames = true`), but **do not**
    /// unconditionally resend frames that already went out on the wire
    /// (`seq_rebase_resend_sent_frames = false`). The middle key is gated by
    /// proof; the last one requires no proof — if the latter is ever mistakenly
    /// set to true, orders may be duplicated, so all three defaults need tests
    /// guarding them.
    #[test]
    fn seq_desync_keys_defaults_and_overrides() {
        let root = load_from_toml_str("").unwrap();
        let d = root.resolve("order_forward");
        assert!(d.keep_sending_on_seq_desync);
        assert!(!d.seq_rebase_resend_sent_frames);
        assert!(d.seq_rebase_resend_same_link_frames);
        assert_eq!(d.seq_rebase_min_interval_ms, 500);
        assert_eq!(d.seq_rebase_max_per_min, 12);

        let toml_str = r#"
[redundant_channel.defaults]
keep_sending_on_seq_desync = true
seq_rebase_resend_sent_frames = false
seq_rebase_resend_same_link_frames = true
seq_rebase_min_interval_ms = 500
seq_rebase_max_per_min = 12

[redundant_channel.overrides.order_forward]
ack_model = "resend"
resend_retention_ms = 30000

[redundant_channel.overrides.idempotent_peer]
keep_sending_on_seq_desync = false
seq_rebase_resend_sent_frames = true
seq_rebase_resend_same_link_frames = false
seq_rebase_min_interval_ms = 1500
seq_rebase_max_per_min = 3
"#;
        let root = load_from_toml_str(toml_str).unwrap();

        // Channels not listed inherit defaults
        let inherited = root.resolve("order_forward");
        assert!(inherited.keep_sending_on_seq_desync);
        assert!(!inherited.seq_rebase_resend_sent_frames);
        assert!(inherited.seq_rebase_resend_same_link_frames);
        assert_eq!(inherited.seq_rebase_min_interval_ms, 500);
        assert_eq!(inherited.seq_rebase_max_per_min, 12);
        let rt = inherited.to_runtime("account ", 0);
        assert!(rt.keep_sending_on_seq_desync);
        assert!(!rt.seq_rebase_resend_sent_frames);
        assert!(rt.seq_rebase_resend_same_link_frames);
        assert_eq!(rt.seq_rebase_min_interval_ms, 500);
        assert_eq!(rt.seq_rebase_max_per_min, 12);

        // A single channel can be overridden independently
        let overridden = root.resolve("idempotent_peer");
        assert!(!overridden.keep_sending_on_seq_desync);
        assert!(overridden.seq_rebase_resend_sent_frames);
        assert!(!overridden.seq_rebase_resend_same_link_frames);
        assert_eq!(overridden.seq_rebase_min_interval_ms, 1500);
        assert_eq!(overridden.seq_rebase_max_per_min, 3);
    }

    /// Feed a full TOML into `load_from_toml_str`, confirming that the key
    /// fields of each channel parse and the merged values match expectations;
    /// unrelated to OnceLock, fully independent.
    #[test]
    fn configs_section_round_trip() {
        let toml_str = r#"
[redundant_channel.defaults]
slot_count = 2
heartbeat_interval_ms = 500
heartbeat_timeout_ms = 1500
heartbeat_miss_threshold = 3
reconnect_backoff_initial_us = 100000
reconnect_backoff_max_us = 10000000
writer_mpsc_capacity = 512
outbox_high_water_bytes = 67108864
outbox_deadline_ms = 30000
ack_batch_size = 16
ack_batch_interval_ms = 5

[redundant_channel.overrides.order_forward]
ack_model = "resend"
resend_retention_ms = 30000
outbox_high_water_bytes = 134217728
outbox_deadline_ms = 10000
shards = 4
slots_per_shard = 2

[redundant_channel.overrides.account_link]
shards = 4
slots_per_shard = 2

[redundant_channel.overrides.best_effort]
ack_model = "fire_and_forget"
"#;
        let root = load_from_toml_str(toml_str).unwrap();

        // Order forwarding (order_forward)
        let r7 = root.resolve("order_forward");
        match &r7.ack_model {
            AckModel::Resend { retention_ms } => assert_eq!(*retention_ms, 30_000),
            other => panic!("order_forward expected Resend, got {:?}", other),
        }
        assert_eq!(r7.outbox_high_water_bytes, 128 * 1024 * 1024);
        assert_eq!(r7.outbox_deadline_ms, 10_000);
        assert_eq!(r7.shards, 4);
        assert_eq!(r7.slots_per_shard, 2);
        // Non-overridden fields inherit defaults
        assert_eq!(r7.heartbeat_interval_ms, 500);

        // dispatch <-> account (account_link)
        let r1 = root.resolve("account_link");
        assert!(matches!(r1.ack_model, AckModel::Cumulative));
        assert_eq!(r1.shards, 4);
        assert_eq!(r1.slots_per_shard, 2);
        // outbox_high_water_bytes in defaults is 64 MiB
        assert_eq!(r1.outbox_high_water_bytes, 64 * 1024 * 1024);

        // Channel that needs no ack (best_effort)
        let r8 = root.resolve("best_effort");
        assert!(matches!(r8.ack_model, AckModel::FireAndForget));

        // Remaining labels use pure defaults (resolvable even without being listed in overrides)
        for label in ["reply_dispatch", "reply_intake", "system"] {
            let r = root.resolve(label);
            assert!(
                matches!(r.ack_model, AckModel::Cumulative),
                "{} expected Cumulative",
                label
            );
            assert_eq!(r.slot_count, 2, "{} slot_count", label);
            assert_eq!(r.outbox_high_water_bytes, 64 * 1024 * 1024, "{} high_water", label);
            assert_eq!(r.outbox_deadline_ms, 30_000, "{} deadline", label);
            assert_eq!(r.shards, 0, "{} non-sharded", label);
        }
    }
}
