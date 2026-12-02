//! K5 connection fleet: one set of `RedundantChannel<TcpTransport>` instances per distinct route address.
//!
//! - Acknowledgment mode is RESEND: the peer sends NACK only for sequence gaps and treats
//!   messages past the retention period as processed. The retention period comes from
//!   `[redundant_channel.overrides.order_forward]`.
//! - Each endpoint opens `shards` channels. Account hashing pins each account to one channel to
//!   preserve order. Each channel uses the endpoint's `slots_per_shard` connection slots
//!   (default: 2 across hosts).
//! - Peer rejects and channel drops are passed to the injected [`RejectNotifier`].

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use bytes::Bytes;
use tracing::info;

use kunlun_common::account_id::FullAccount;
use kunlun_common::order_routing::{EndpointSlot, RouteTable};
use kunlun_common::redundant_channel::{run_reconnect_loop, AckModel, RedundantChannel, RejectNotifier};
use kunlun_common::redundant_channel_config::ResolvedRedundantChannelConfig;
use kunlun_common::sharding::shard_for;
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};

use crate::config::ROLE_LABEL;

/// Channel label.
pub const ORDER_FORWARD_LABEL: &str = "order_forward";

/// Default RESEND retention period in milliseconds.
const DEFAULT_RETENTION_MS: u64 = 30_000;

struct SlotConn {
    addr: String,
    endpoints: Vec<String>,
    channels: Vec<Arc<RedundantChannel<TcpTransport>>>,
    outbox_wait: Duration,
}

/// Channels to order endpoints.
pub struct OrderFleet {
    slots: Vec<SlotConn>,
}

impl OrderFleet {
    /// Build channels from the route table and start reconnect loops within a Tokio runtime.
    pub fn start(
        table: &RouteTable,
        resolved: &ResolvedRedundantChannelConfig,
        notifier: Arc<dyn RejectNotifier>,
    ) -> Arc<Self> {
        let retention_ms = match resolved.ack_model {
            AckModel::Resend { retention_ms } => retention_ms,
            _ => DEFAULT_RETENTION_MS,
        };
        let mut slots = Vec::with_capacity(table.slot_count());
        for i in 0..table.slot_count() {
            let slot = EndpointSlot(i);
            let addr = table.slot_addr(slot).unwrap_or_default().to_string();
            let Some(ep) = table.slot_endpoint(slot) else {
                continue;
            };
            let endpoints: Vec<String> = table
                .endpoints()
                .iter()
                .filter(|e| e.addr == addr)
                .map(|e| e.name.clone())
                .collect();
            let shards = ep.shards.max(1);
            let mut channels = Vec::with_capacity(shards);
            for s in 0..shards {
                let shard_id = if shards > 1 { s as u16 } else { SHARD_ID_NONE };
                let mut cfg = resolved.to_runtime(ROLE_LABEL, shard_id);
                cfg.ack_model = AckModel::Resend { retention_ms };
                cfg.slot_count = ep.slots_per_shard.max(1);
                cfg.outbox_high_water_bytes = ep.outbox_high_water_bytes;
                let transport = Arc::new(
                    TcpTransport::new(addr.clone())
                        .with_tcp_keepalive(Duration::from_secs(30), Duration::from_secs(10)),
                );
                let slot_count = cfg.slot_count;
                let ch = RedundantChannel::new(ChannelId::new_v4(), transport, cfg, None, Some(notifier.clone()));
                for k in 0..slot_count {
                    tokio::spawn(run_reconnect_loop(ch.clone(), k));
                }
                channels.push(ch);
            }
            info!(
                "account.fwd: fleet.slot slot={i} addr={addr} endpoints={} shards={shards} slots.per.shard={} retention.ms={retention_ms}",
                endpoints.join(","),
                ep.slots_per_shard
            );
            slots.push(SlotConn {
                addr,
                endpoints,
                channels,
                outbox_wait: Duration::from_millis(ep.outbox_wait_ms),
            });
        }
        Arc::new(Self { slots })
    }

    /// Number of slots (distinct addresses).
    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// Address for a slot.
    pub fn slot_addr(&self, slot: usize) -> &str {
        self.slots.get(slot).map_or("-", |s| s.addr.as_str())
    }

    /// Endpoint names associated with a slot.
    pub fn slot_endpoints(&self, slot: usize) -> &[String] {
        self.slots.get(slot).map_or(&[], |s| s.endpoints.as_slice())
    }

    /// Whether a slot can accept orders: every shard channel has a live connection and no sequence desynchronization.
    pub async fn slot_up(&self, slot: usize) -> bool {
        let Some(s) = self.slots.get(slot) else {
            return false;
        };
        for ch in &s.channels {
            if ch.is_link_degraded() || !ch.any_slot_up().await {
                return false;
            }
        }
        !s.channels.is_empty()
    }

    /// Send a K5 payload, waiting up to the endpoint's configured timeout if the outbox is full.
    pub async fn send(&self, slot: usize, fa: &FullAccount, payload: Bytes) -> Result<()> {
        let s = self
            .slots
            .get(slot)
            .ok_or_else(|| anyhow!("unknown endpoint slot {slot}"))?;
        let idx = shard_for(&fa.to_string(), s.channels.len());
        let ch = s
            .channels
            .get(idx)
            .ok_or_else(|| anyhow!("no channel for slot {slot}"))?;
        ch.send_bounded(payload, s.outbox_wait).await.map(|_| ())
    }

    /// Sum of pending queue depths across a slot's channels.
    pub async fn outbox_depth(&self, slot: usize) -> usize {
        let Some(s) = self.slots.get(slot) else {
            return 0;
        };
        let mut n = 0;
        for ch in &s.channels {
            n += ch.outbox_depth().await;
        }
        n
    }
}
