//! Control-channel subscriber registry.
//!
//! - Index subscribers by `ChannelId`, which persists across client reconnects.
//! - Push to the client's current connection. Record the push handle on subscription and replace
//!   it after any inbound message on that channel, including ready or query after reconnect.
//! - Remove subscribers on push failure; clients can subscribe again.
//! - Distribute ready events by broadcast channel so concurrent halt broadcasts can each collect
//!   the acknowledgments they need.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kunlun_common::redundant_tcp_server::SessionPushHandle;
use kunlun_common::system_redundant_client::KIND_PREFIX_STOP_SENDING;
use kunlun_common::uds_mux_protocol::ChannelId;
use tokio::sync::broadcast;
use tracing::{info, warn};

use crate::protocol::ControlPush;

/// Control-channel subscriber.
#[derive(Clone)]
pub struct Subscriber {
    /// Client channel ID.
    pub channel_id: ChannelId,
    /// Service name.
    pub service: String,
    /// Peer address of the current connection.
    pub peer: SocketAddr,
    push: Arc<SessionPushHandle>,
}

/// Ready acknowledgment from a client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadyEvent {
    /// Source channel.
    pub channel_id: ChannelId,
    /// Market value: `fx`, `cna`, or `all`.
    pub market: String,
}

/// Result of a trading-halt broadcast.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BroadcastOutcome {
    /// Market field in the pushed JSON.
    pub market: String,
    /// Number of subscribers reached.
    pub pushed: usize,
    /// Number of subscribers returning ready before the deadline.
    pub ready: usize,
    /// Subscribers reached but not ready before the deadline (`service@channel`).
    pub missing: Vec<String>,
    /// Subscribers removed after a failed push.
    pub failed: Vec<String>,
}

/// Subscriber registry.
pub struct AccountRegistry {
    subs: Mutex<HashMap<ChannelId, Subscriber>>,
    ready_tx: broadcast::Sender<ReadyEvent>,
}

impl Default for AccountRegistry {
    fn default() -> Self {
        Self::new()
    }
}

fn label(service: &str, cid: &ChannelId) -> String {
    format!("{service}@{}", cid.short_hex())
}

/// Push payload: `[0x04][ControlPush JSON]`.
pub fn encode_push(push: &ControlPush) -> Vec<u8> {
    let json = push.to_json();
    let mut out = Vec::with_capacity(1 + json.len());
    out.push(KIND_PREFIX_STOP_SENDING);
    out.extend_from_slice(&json);
    out
}

impl AccountRegistry {
    /// Create an empty registry.
    pub fn new() -> Self {
        let (ready_tx, _) = broadcast::channel(256);
        Self {
            subs: Mutex::new(HashMap::new()),
            ready_tx,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<ChannelId, Subscriber>> {
        self.subs.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Register a subscriber or replace its connection; return whether it was replaced.
    pub fn register(
        &self,
        channel_id: ChannelId,
        service: String,
        peer: SocketAddr,
        push: Arc<SessionPushHandle>,
    ) -> bool {
        let replaced = self
            .lock()
            .insert(
                channel_id,
                Subscriber {
                    channel_id,
                    service: service.clone(),
                    peer,
                    push,
                },
            )
            .is_some();
        info!(
            "system.registry: subscribe svc={service} cid={} peer=\"{peer}\" replaced={replaced}",
            channel_id.short_hex()
        );
        replaced
    }

    /// Update the push target to the connection carrying a new inbound message on this channel.
    pub fn refresh_push(&self, channel_id: &ChannelId, peer: SocketAddr, push: &Arc<SessionPushHandle>) {
        let mut g = self.lock();
        if let Some(s) = g.get_mut(channel_id) {
            if !Arc::ptr_eq(&s.push, push) {
                s.push = push.clone();
                s.peer = peer;
                info!(
                    "system.registry: push.target.refreshed svc={} cid={} peer=\"{peer}\"",
                    s.service,
                    channel_id.short_hex()
                );
            }
        }
    }

    /// Remove a subscriber.
    pub fn remove(&self, channel_id: &ChannelId) -> Option<Subscriber> {
        let r = self.lock().remove(channel_id);
        if let Some(s) = &r {
            warn!(
                "system.registry: removed svc={} cid={}",
                s.service,
                channel_id.short_hex()
            );
        }
        r
    }

    /// Number of subscribers.
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// Whether the registry is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether a channel has subscribed.
    pub fn contains(&self, channel_id: &ChannelId) -> bool {
        self.lock().contains_key(channel_id)
    }

    /// Record a ready acknowledgment from a client.
    pub fn on_ready(&self, channel_id: ChannelId, market: String) {
        info!("system.registry: ready cid={} market={market}", channel_id.short_hex());
        let _ = self.ready_tx.send(ReadyEvent { channel_id, market });
    }

    /// Subscribe to ready events.
    pub fn subscribe_ready(&self) -> broadcast::Receiver<ReadyEvent> {
        self.ready_tx.subscribe()
    }

    fn snapshot(&self) -> Vec<Subscriber> {
        self.lock().values().cloned().collect()
    }

    /// Push to one subscriber and remove it on failure.
    pub async fn push_to(&self, channel_id: &ChannelId, push: &ControlPush) -> bool {
        let target = self.lock().get(channel_id).cloned();
        let Some(s) = target else {
            return false;
        };
        match s.push.push(&encode_push(push)).await {
            Ok(()) => true,
            Err(e) => {
                warn!(
                    "system.registry: push.failed svc={} cid={} err=\"{e}\"",
                    s.service,
                    channel_id.short_hex()
                );
                self.remove(channel_id);
                false
            }
        }
    }

    /// Push to all subscribers and return successful channels and failed subscriber labels.
    pub async fn broadcast(&self, push: &ControlPush) -> (Vec<(ChannelId, String)>, Vec<String>) {
        let payload = encode_push(push);
        let mut ok = Vec::new();
        let mut failed = Vec::new();
        for s in self.snapshot() {
            match s.push.push(&payload).await {
                Ok(()) => ok.push((s.channel_id, label(&s.service, &s.channel_id))),
                Err(e) => {
                    warn!(
                        "system.registry: push.failed svc={} cid={} err=\"{e}\"",
                        s.service,
                        s.channel_id.short_hex()
                    );
                    self.remove(&s.channel_id);
                    failed.push(label(&s.service, &s.channel_id));
                }
            }
        }
        (ok, failed)
    }

    /// Broadcast stop_sending and wait up to `timeout` for ready acknowledgments for the same market.
    pub async fn broadcast_stop_and_wait(&self, push: &ControlPush, timeout: Duration) -> BroadcastOutcome {
        let market = push.market().to_string();
        let mut ready_rx = self.subscribe_ready();
        let (ok, failed) = self.broadcast(push).await;
        let mut waiting: HashMap<ChannelId, String> = ok.into_iter().collect();
        let pushed = waiting.len();
        let deadline = tokio::time::Instant::now() + timeout;
        while !waiting.is_empty() {
            match tokio::time::timeout_at(deadline, ready_rx.recv()).await {
                Ok(Ok(ev)) => {
                    if ev.market == market {
                        waiting.remove(&ev.channel_id);
                    }
                }
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => {}
                Ok(Err(broadcast::error::RecvError::Closed)) | Err(_) => {
                    break;
                }
            }
        }
        let mut missing: Vec<String> = waiting.into_values().collect();
        missing.sort();
        let outcome = BroadcastOutcome {
            market,
            pushed,
            ready: pushed - missing.len(),
            missing,
            failed,
        };
        if outcome.missing.is_empty() && outcome.failed.is_empty() {
            info!(
                "system.registry: stop.broadcast.done market={} pushed={} ready={}",
                outcome.market, pushed, outcome.ready
            );
        } else {
            warn!(
                "system.registry: stop.broadcast.partial market={} pushed={} ready={} missing={:?} failed={:?}",
                outcome.market, pushed, outcome.ready, outcome.missing, outcome.failed
            );
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_payload_has_kind_prefix() {
        let p = encode_push(&ControlPush::StopSending {
            market: "fx".into(),
            reason: "schedule".into(),
            causes: vec!["schedule".into()],
        });
        assert_eq!(p[0], KIND_PREFIX_STOP_SENDING);
        let v: serde_json::Value = serde_json::from_slice(&p[1..]).unwrap();
        assert_eq!(v["action"], "stop_sending");
        assert_eq!(v["market"], "fx");
    }

    #[tokio::test]
    async fn broadcast_with_no_subscribers_returns_immediately() {
        let r = AccountRegistry::new();
        let push = ControlPush::StopSending {
            market: "all".into(),
            reason: "x".into(),
            causes: Vec::new(),
        };
        let out = r.broadcast_stop_and_wait(&push, Duration::from_secs(5)).await;
        assert_eq!(out.pushed, 0);
        assert!(out.missing.is_empty());
        assert!(r.is_empty());
    }

    #[tokio::test]
    async fn ready_events_are_fanned_out() {
        let r = AccountRegistry::new();
        let mut a = r.subscribe_ready();
        let mut b = r.subscribe_ready();
        let cid = ChannelId::from_bytes([1; 16]);
        r.on_ready(cid, "cna".into());
        assert_eq!(a.recv().await.unwrap().market, "cna");
        assert_eq!(b.recv().await.unwrap().channel_id, cid);
    }
}
