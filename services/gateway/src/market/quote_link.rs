//! K22: the gateway's subscription at kunlun-quote (subscriber `[market] subscriber`, channel
//! `gateway_quote`), built on the shared [`SubscriptionClient`].
//!
//! ```text
//! MarketHub ─desired set (refs > 0)─► SubscriptionClient ─[0x15] sync / add / remove─► kunlun-quote
//! kunlun-quote ─[0x16] bars and notices, answers─► SubscriptionClient ─events in order─► MarketHub
//! ```
//!
//! - The first declaration is the empty set, right at startup: the first request is a `sync`
//!   of nothing, which removes whatever an earlier run of the gateway left subscribed (the
//!   gateway stores nothing, and its clients reconnect and subscribe again).
//! - Afterwards every change of the union of the connections' symbols is declared; the client
//!   sends the difference (`add` for a symbol's first connection, `remove` after its last one),
//!   and a `sync` of the whole union on every new link, every restart of kunlun-quote, every lost
//!   push, and every `[market] resync_ms`.
//! - The event task only updates memory and queues frames; it never waits on a client.
//! - With `[instruments]` enabled the subscription declares the `instruments` feature, so
//!   kunlun-quote also pushes every published version of the instrument master; the hub tells
//!   every logged-in connection about it.

use std::sync::Arc;

use kunlun_common::quote::client::{ClientStatus, SubscriptionClient, SubscriptionSettings};
use kunlun_common::quote::sub::FEATURE_INSTRUMENTS;
use kunlun_common::uds_mux_protocol::SHARD_ID_NONE;
use tokio::task::JoinHandle;
use tracing::info;

use super::hub::MarketHub;
use crate::config::GatewayConfig;

/// The running K22 link.
pub struct QuoteLink {
    client: SubscriptionClient,
    tasks: Vec<JoinHandle<()>>,
}

impl std::fmt::Debug for QuoteLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QuoteLink")
            .field("subscriber", &self.client.subscriber())
            .finish_non_exhaustive()
    }
}

impl QuoteLink {
    /// Start the subscription client to `[market] quote_addr` (declaring the `instruments`
    /// feature with `[instruments]` enabled), the hub that drives it (declaring the empty set at
    /// once), and the task that hands the client's events to the hub. Must run inside a Tokio
    /// runtime.
    pub fn start(cfg: &GatewayConfig) -> (Arc<MarketHub>, Self) {
        let m = &cfg.market;
        let settings = SubscriptionSettings {
            subscriber: m.subscriber.clone(),
            addr: m.quote_addr.clone(),
            resync_ms: m.resync_ms,
            request_timeout_ms: m.request_timeout_ms,
            event_capacity: 1_024,
        };
        let channel = cfg.quote_channel().to_runtime(crate::ROLE, SHARD_ID_NONE);
        let features = if cfg.instruments.enabled {
            vec![FEATURE_INSTRUMENTS.to_string()]
        } else {
            Vec::new()
        };
        let (client, mut events, mut tasks) = SubscriptionClient::start_with_features(settings, features, channel);
        let declare = client.clone();
        let hub = Arc::new(MarketHub::new(m.max_symbols_per_connection, move |desired| {
            declare.set_desired(desired)
        }));
        hub.publish_now();
        let h = hub.clone();
        tasks.push(tokio::spawn(async move {
            while let Some(ev) = events.recv().await {
                h.on_event(ev);
            }
        }));
        info!(
            "gateway.market: quote.link addr=\"{}\" subscriber={} resync.ms={} timeout.ms={} max_symbols={} max_rps={} instruments={}",
            m.quote_addr,
            m.subscriber,
            m.resync_ms,
            m.request_timeout_ms,
            m.max_symbols_per_connection,
            m.max_requests_per_sec,
            cfg.instruments.enabled
        );
        (hub, Self { client, tasks })
    }

    /// State of the subscription client.
    pub fn status(&self) -> ClientStatus {
        self.client.status()
    }

    /// Stop the client and the event task.
    pub fn stop(self) {
        for t in self.tasks {
            t.abort();
        }
    }
}
