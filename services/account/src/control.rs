//! K7 control channel for per-market trading halts and resumption.
//!
//! - Subscribe to system at startup with `subscribe_control`. Resubscribe whenever `SystemClient`
//!   reports a new connection after a system restart or network recovery, retrying in the background
//!   while system is unavailable. On subscription, system pushes every market's state with
//!   `stop_sending` or `resume_sending` and reason `state_sync`, restoring halts after restart.
//! - On `stop_sending`, set the market's halt causes (`causes`, or the cause `reason` names when
//!   a push has none) so new, cancel, and replace orders are rejected; notify all sessions over
//!   K4; broadcast `DrainBarrier` to all shards and drain the forwarding queue; then return
//!   `ready` after previously accepted orders have reached order.
//! - On `resume_sending`, clear the causes and notify sessions.
//! - Apply causes synchronously in push arrival order; notify sessions only when a market's halt
//!   starts or ends.
//!
//! A market whose session schedule the off-hours queue owns ignores the `schedule` cause
//! (`schedule.halt.ignored`): it keeps taking orders into the queue and releasing them, and halts
//! only for an operational cause (`order_stop`, any other name, or a push naming none, such as
//! the `state_sync` of an earlier system).
//!
//! A push payload starts with a type byte followed by JSON; parsing skips to the first `{`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use serde::Deserialize;
use serde_json::json;
use tracing::{info, warn};

use kunlun_common::audit::{kind as audit_kind, AuditEvent, AuditSink};
use kunlun_common::market::Market;
use kunlun_common::redundant_channel::ServerPushHandler;
use kunlun_common::risk_management::{Dispatcher, ShardMessage};
use kunlun_common::system_redundant_client::SystemClient;
use kunlun_common::wire::client::NotificationKind;
use kunlun_common::wire::link::Target;

use crate::config::{SystemSection, SERVICE_NAME};
use crate::forward::Forwarder;
use crate::gate::{HaltCauses, HaltFlags, MarketScope};
use crate::link::Downlink;

/// Control push message.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ControlMessage {
    /// Halt order submission.
    StopSending {
        /// `fx`／`cna`／`all`
        market: String,
        /// What triggered the push.
        #[serde(default)]
        reason: Option<String>,
        /// Every cause holding the markets (`schedule`, `order_stop`).
        #[serde(default)]
        causes: Option<Vec<String>>,
    },
    /// Resume order submission.
    ResumeSending {
        /// `fx`／`cna`／`all`
        market: String,
    },
}

/// Parse a push payload, optionally prefixed by a type byte.
pub fn parse_push(payload: &[u8]) -> Result<ControlMessage> {
    let start = payload
        .iter()
        .position(|b| *b == b'{')
        .ok_or_else(|| anyhow!("push payload is not JSON"))?;
    Ok(serde_json::from_slice(&payload[start..])?)
}

/// Control channel.
pub struct ControlChannel {
    halts: Arc<HaltFlags>,
    dispatcher: Arc<Dispatcher>,
    forwarder: Arc<Forwarder>,
    downlink: Arc<Downlink>,
    audit: Arc<dyn AuditSink>,
    drain_timeout: Duration,
}

impl ControlChannel {
    /// Create the channel.
    pub fn new(
        halts: Arc<HaltFlags>,
        dispatcher: Arc<Dispatcher>,
        forwarder: Arc<Forwarder>,
        downlink: Arc<Downlink>,
        audit: Arc<dyn AuditSink>,
        drain_timeout: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            halts,
            dispatcher,
            forwarder,
            downlink,
            audit,
            drain_timeout,
        })
    }

    /// Handle a push and return the `ready` response to system for a trading halt.
    pub async fn on_message(&self, msg: ControlMessage) -> Option<serde_json::Value> {
        let scope = self.apply(&msg)?;
        Some(self.drain_and_ready(scope).await)
    }

    /// Apply the pushed causes synchronously and return the scope to drain for a halt.
    ///
    /// Audit and notify sessions only for markets whose halt starts or ends; subscription state
    /// sync causes no duplicate notice.
    pub fn apply(&self, msg: &ControlMessage) -> Option<MarketScope> {
        match msg {
            ControlMessage::StopSending { market, reason, causes } => {
                let Some(scope) = MarketScope::parse(market) else {
                    warn!("account.ctrl: stop.unknown.market market={market}");
                    return None;
                };
                let halt = HaltCauses::from_push(reason.as_deref(), causes.as_deref());
                let ignored: Vec<_> = scope
                    .markets()
                    .into_iter()
                    .filter(|m| {
                        self.halts.owns_schedule(*m)
                            && halt.contains(HaltCauses::SCHEDULE)
                            && !self.halts.causes(*m).contains(HaltCauses::SCHEDULE)
                    })
                    .collect();
                let changed = self.halts.set_causes(scope, halt);
                warn!(
                    "account.ctrl: stop.sending market={} reason={} causes={} changed={}",
                    scope.as_str(),
                    reason.as_deref().unwrap_or("-"),
                    halt.names().join(","),
                    changed.len()
                );
                for m in ignored {
                    warn!("account.ctrl: schedule.halt.ignored mkt={m} hint=\"queue owns the session schedule; set system [markets.{m}] always open\"");
                }
                // A push may end a halt too: an operational cause gone while only a schedule the
                // queue owns still holds the market.
                let (halted, resumed): (Vec<Market>, Vec<Market>) =
                    changed.into_iter().partition(|m| self.halts.is_halted(*m));
                for (markets, is_halt) in [(halted, true), (resumed, false)] {
                    if markets.is_empty() {
                        continue;
                    }
                    let names: Vec<&str> = markets.iter().map(|m| m.as_str()).collect();
                    self.audit.record(
                        AuditEvent::now("account", audit_kind::MARKET_HALT).detail(
                            json!({ "market": scope.as_str(), "halted": is_halt, "reason": reason, "causes": halt.names(), "markets": names })
                        )
                    );
                    if is_halt {
                        self.notify(scope, &markets, NotificationKind::MarketHalted, "market halted");
                    } else {
                        self.notify(scope, &markets, NotificationKind::MarketResumed, "market resumed");
                    }
                }
                Some(scope)
            }
            ControlMessage::ResumeSending { market } => {
                let Some(scope) = MarketScope::parse(market) else {
                    warn!("account.ctrl: resume.unknown.market market={market}");
                    return None;
                };
                let changed = self.halts.set_causes(scope, HaltCauses::NONE);
                info!(
                    "account.ctrl: resume.sending market={} changed={}",
                    scope.as_str(),
                    changed.len()
                );
                if !changed.is_empty() {
                    let markets: Vec<&str> = changed.iter().map(|m| m.as_str()).collect();
                    self.audit.record(
                        AuditEvent::now("account", audit_kind::MARKET_HALT)
                            .detail(json!({ "market": scope.as_str(), "halted": false, "markets": markets })),
                    );
                    self.notify(scope, &changed, NotificationKind::MarketResumed, "market resumed");
                }
                None
            }
        }
    }

    /// Drain shard and forwarding queues after a halt, then return the `ready` payload.
    async fn drain_and_ready(&self, scope: MarketScope) -> serde_json::Value {
        let started = Instant::now();
        let (drained, total) = drain_shards(&self.dispatcher, self.drain_timeout).await;
        let forward_drained = self.forwarder.barrier(self.drain_timeout).await;
        info!(
            "account.ctrl: drain.done market={} shards={drained}/{total} forward={forward_drained} elapsed.ms={}",
            scope.as_str(),
            started.elapsed().as_millis()
        );
        json!({ "action": "ready", "market": scope.as_str() })
    }

    /// Notify every session of the markets whose halt started or ended: one notice without a
    /// market when a push for all markets started or ended the halt of every market, one per
    /// market otherwise.
    fn notify(&self, scope: MarketScope, changed: &[Market], kind: NotificationKind, text: &str) {
        if scope == MarketScope::All && changed.len() == Market::ALL.len() {
            self.downlink.notify(Target::All, kind, None, text);
            return;
        }
        for m in changed {
            self.downlink.notify(Target::All, kind, Some(*m), text);
        }
    }

    /// Maintain the subscription in the background, retrying failures and resubscribing on reconnect.
    pub fn spawn_subscriber(
        self: &Arc<Self>,
        client: Arc<SystemClient>,
        cfg: SystemSection,
    ) -> tokio::task::JoinHandle<()> {
        let me = self.clone();
        tokio::spawn(async move {
            let retry = Duration::from_millis(cfg.retry_interval_ms.max(50));
            let timeout = Duration::from_millis(cfg.request_timeout_ms.max(100));
            let mut reconnects = client.subscribe_reconnects();
            let mut resubscribe = false;
            loop {
                if !client.is_up().await {
                    // Wait for the next connection establishment.
                    if reconnects.changed().await.is_err() {
                        return;
                    }
                    continue;
                }
                // This subscription covers connection events observed so far.
                reconnects.borrow_and_update();
                match me.subscribe(&client, timeout).await {
                    Ok(()) => {
                        info!("account.ctrl: subscribed service={SERVICE_NAME} resubscribe={resubscribe}");
                        if reconnects.changed().await.is_err() {
                            return;
                        }
                        warn!("account.ctrl: system.link.reestablished action=resubscribe");
                        resubscribe = true;
                    }
                    Err(e) => {
                        warn!(
                            "account.ctrl: subscribe.failed err=\"{e}\" retry.ms={}",
                            retry.as_millis()
                        );
                        tokio::time::sleep(retry).await;
                    }
                }
            }
        })
    }

    async fn subscribe(self: &Arc<Self>, client: &Arc<SystemClient>, timeout: Duration) -> Result<()> {
        let handler: Arc<dyn ServerPushHandler> = Arc::new(PushHandler {
            ctrl: self.clone(),
            client: client.clone(),
        });
        let req = json!({ "action": "subscribe_control", "service": SERVICE_NAME });
        let reply = client.subscribe(&serde_json::to_vec(&req)?, handler, timeout).await?;
        let start = reply.iter().position(|b| *b == b'{').unwrap_or(0);
        let v: serde_json::Value = serde_json::from_slice(&reply[start..]).unwrap_or(serde_json::Value::Null);
        if v.get("ok").and_then(serde_json::Value::as_bool) == Some(false) {
            return Err(anyhow!(
                "system rejected subscription: {}",
                v.get("error").and_then(serde_json::Value::as_str).unwrap_or("-")
            ));
        }
        Ok(())
    }
}

struct PushHandler {
    ctrl: Arc<ControlChannel>,
    client: Arc<SystemClient>,
}

impl ServerPushHandler for PushHandler {
    fn handle(&self, _seq: u64, _status: u8, payload: Vec<u8>) {
        let msg = match parse_push(&payload) {
            Ok(m) => m,
            Err(e) => {
                warn!("account.ctrl: push.unparsable err=\"{e}\" len={}", payload.len());
                return;
            }
        };
        // Apply flags immediately in push arrival order; drain and send ready in the background.
        let Some(scope) = self.ctrl.apply(&msg) else {
            return;
        };
        let ctrl = self.ctrl.clone();
        let client = self.client.clone();
        tokio::spawn(async move {
            {
                let ready = ctrl.drain_and_ready(scope).await;
                match serde_json::to_vec(&ready) {
                    Ok(bytes) => {
                        if let Err(e) = client.send_ready(&bytes).await {
                            warn!("account.ctrl: ready.send.failed err=\"{e}\"");
                        }
                    }
                    Err(e) => warn!("account.ctrl: ready.encode.failed err=\"{e}\""),
                }
            }
        });
    }
}

/// Broadcast a drain barrier to all shards and await acknowledgments; return `(acknowledged, total)`.
pub async fn drain_shards(dispatcher: &Arc<Dispatcher>, timeout: Duration) -> (usize, usize) {
    let total = dispatcher.num_shards();
    if total == 0 {
        return (0, 0);
    }
    let (ack_tx, ack_rx) = crossbeam_channel::bounded::<()>(total);
    dispatcher.broadcast(|| ShardMessage::DrainBarrier { ack_tx: ack_tx.clone() });
    drop(ack_tx);
    let drained = tokio::task::spawn_blocking(move || {
        let deadline = Instant::now() + timeout;
        let mut n = 0;
        while n < total {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            match ack_rx.recv_timeout(left) {
                Ok(()) => n += 1,
                Err(_) => break,
            }
        }
        n
    })
    .await
    .unwrap_or(0);
    (drained, total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::customer::FileClientRepository;
    use kunlun_common::market::Market;

    #[test]
    fn push_parsing() {
        let stop = [
            &[0x04u8][..],
            br#"{"action":"stop_sending","market":"fx","reason":"order_stop"}"#,
        ]
        .concat();
        assert_eq!(
            parse_push(&stop).unwrap(),
            ControlMessage::StopSending {
                market: "fx".into(),
                reason: Some("order_stop".into()),
                causes: None
            }
        );
        let with_causes =
            br#"{"action":"stop_sending","market":"cna","reason":"state_sync","causes":["schedule","order_stop"]}"#;
        assert_eq!(
            parse_push(with_causes).unwrap(),
            ControlMessage::StopSending {
                market: "cna".into(),
                reason: Some("state_sync".into()),
                causes: Some(vec!["schedule".into(), "order_stop".into()])
            }
        );
        assert_eq!(
            parse_push(br#"{"action":"resume_sending","market":"all"}"#).unwrap(),
            ControlMessage::ResumeSending { market: "all".into() }
        );
        assert!(parse_push(b"\x04nope").is_err());
        assert!(parse_push(br#"{"action":"reboot"}"#).is_err());
    }

    #[tokio::test]
    async fn stop_drains_and_resume_clears() {
        let clients =
            FileClientRepository::from_toml_str("[[client]]\nfull_account = \"A0010000001\"\nmarkets = [\"fx\"]\n")
                .unwrap();
        let (dispatcher, shards) = crate::risk::build_shards(&clients, 2, 16);
        let readiness = crate::risk::EngineReadiness::new(2);
        let metrics = Arc::new(crate::metrics::Metrics::default());
        let (down, _drx) = Downlink::new(16, metrics.clone());
        let (forwarder, mut frx) = Forwarder::new(16);
        tokio::spawn(async move {
            while let Some(item) = frx.recv().await {
                if let crate::forward::ForwardItem::Barrier(ack) = item {
                    let _ = ack.send(());
                }
            }
        });
        let cache = Arc::new(crate::order_cache::OrderCache::new(Arc::new(
            crate::wal::WalHandle::disabled("o", crate::wal::ORDER_WAL_MAGIC),
        )));
        let notices = crate::notify::OrderNotices::new(
            cache,
            down.clone(),
            dispatcher.clone(),
            metrics,
            Arc::new(kunlun_common::audit::NoopAuditSink),
            Arc::new(crate::queue::OffHoursQueue::disabled()),
        );
        let handles = crate::risk::spawn_shard_workers(
            shards,
            &crate::risk::PassThroughFactory,
            &kunlun_common::product::StaticSymbolRepository::empty(),
            &clients,
            crate::forward::ForwardSink::new(forwarder.clone(), notices),
            readiness,
            Duration::from_millis(20),
        );
        let halts = Arc::new(HaltFlags::default());
        let ctrl = ControlChannel::new(
            halts.clone(),
            dispatcher.clone(),
            forwarder,
            down,
            Arc::new(kunlun_common::audit::NoopAuditSink),
            Duration::from_secs(2),
        );
        let ready = ctrl
            .on_message(ControlMessage::StopSending {
                market: "fx".into(),
                reason: None,
                causes: None,
            })
            .await
            .unwrap();
        assert_eq!(ready, json!({ "action": "ready", "market": "fx" }));
        assert!(halts.is_halted(Market::Fx));
        assert!(!halts.is_halted(Market::CnA));
        assert_eq!(drain_shards(&dispatcher, Duration::from_secs(2)).await, (2, 2));
        assert!(ctrl
            .on_message(ControlMessage::ResumeSending { market: "all".into() })
            .await
            .is_none());
        assert!(!halts.is_halted(Market::Fx));
        dispatcher.broadcast(|| ShardMessage::ShutdownEngine);
        for h in handles {
            h.join().unwrap();
        }
    }

    fn stop(market: &str, reason: Option<&str>, causes: Option<&[&str]>) -> ControlMessage {
        ControlMessage::StopSending {
            market: market.into(),
            reason: reason.map(Into::into),
            causes: causes.map(|c| c.iter().map(|s| s.to_string()).collect()),
        }
    }

    /// A channel whose halts own the A-share schedule, with a receiver of its notices.
    fn owning_channel() -> (
        Arc<ControlChannel>,
        Arc<HaltFlags>,
        tokio::sync::mpsc::Receiver<kunlun_common::wire::link::LinkDown>,
    ) {
        let clients = FileClientRepository::default();
        let (dispatcher, _shards) = crate::risk::build_shards(&clients, 1, 4);
        let (down, rx) = Downlink::new(16, Arc::new(crate::metrics::Metrics::default()));
        let (forwarder, _frx) = Forwarder::new(4);
        let halts = Arc::new(HaltFlags::new([Market::CnA]));
        let ctrl = ControlChannel::new(
            halts.clone(),
            dispatcher,
            forwarder,
            down,
            Arc::new(kunlun_common::audit::NoopAuditSink),
            Duration::from_millis(10),
        );
        (ctrl, halts, rx)
    }

    const HALTED: u16 = NotificationKind::MarketHalted as u16;
    const RESUMED: u16 = NotificationKind::MarketResumed as u16;

    fn notices(
        rx: &mut tokio::sync::mpsc::Receiver<kunlun_common::wire::link::LinkDown>,
    ) -> Vec<(u16, Option<Market>)> {
        let mut out = Vec::new();
        while let Ok(d) = rx.try_recv() {
            if let kunlun_common::wire::link::DownBody::Notification(n) = d.body {
                out.push((n.kind, n.market));
            }
        }
        out
    }

    #[test]
    fn a_queue_market_ignores_its_schedule_and_halts_for_operational_causes() {
        let (ctrl, halts, mut rx) = owning_channel();
        // The schedule closes both markets: FX halts, the A-share queue keeps its own schedule.
        assert_eq!(
            ctrl.apply(&stop("all", Some("schedule"), Some(&["schedule"]))),
            Some(MarketScope::All)
        );
        assert!(halts.is_halted(Market::Fx));
        assert!(!halts.is_halted(Market::CnA));
        assert_eq!(halts.causes(Market::CnA), HaltCauses::SCHEDULE);
        assert_eq!(notices(&mut rx), [(HALTED, Some(Market::Fx))]);
        // order stops: the A-share market halts too; FX was halted already.
        ctrl.apply(&stop("cna", Some("order_stop"), Some(&["schedule", "order_stop"])));
        assert!(halts.is_halted(Market::CnA));
        assert_eq!(halts.causes(Market::CnA).names(), ["schedule", "order_stop"]);
        assert_eq!(notices(&mut rx), [(HALTED, Some(Market::CnA))]);
        // order resumes while the schedule still holds the market: it takes orders again.
        ctrl.apply(&stop("cna", Some("order_stop"), Some(&["schedule"])));
        assert!(!halts.is_halted(Market::CnA));
        assert_eq!(notices(&mut rx), [(RESUMED, Some(Market::CnA))]);
        assert!(ctrl
            .apply(&ControlMessage::ResumeSending { market: "all".into() })
            .is_none());
        assert!(!halts.is_halted(Market::Fx));
        assert_eq!(halts.causes(Market::CnA), HaltCauses::NONE);
        assert_eq!(notices(&mut rx), [(RESUMED, Some(Market::Fx))], "only FX's halt ended");
    }

    #[test]
    fn a_push_without_causes_takes_the_cause_its_reason_names() {
        let (ctrl, halts, _rx) = owning_channel();
        // An earlier system: a schedule push is still a schedule halt.
        ctrl.apply(&stop("cna", Some("schedule"), None));
        assert!(!halts.is_halted(Market::CnA));
        // Its state sync names no cause: an operational halt.
        ctrl.apply(&stop("cna", Some("state_sync"), None));
        assert!(halts.is_halted(Market::CnA));
        assert_eq!(halts.causes(Market::CnA), HaltCauses::OTHER);
        ctrl.apply(&stop("cna", None, Some(&[])));
        assert!(halts.is_halted(Market::CnA), "no reason and no causes");
        ctrl.apply(&stop("cna", Some("maintenance"), Some(&["maintenance"])));
        assert_eq!(halts.causes(Market::CnA).names(), ["other"]);
        assert_eq!(HaltCauses::from_push(Some("order_stop"), None), HaltCauses::ORDER_STOP);
        assert_eq!(
            HaltCauses::from_names(&["schedule", "order_stop", "x"]).names(),
            ["schedule", "order_stop", "other"]
        );
        // A market whose schedule the queue does not own halts for every cause.
        let plain = HaltFlags::default();
        plain.set_causes(MarketScope::One(Market::CnA), HaltCauses::SCHEDULE);
        assert!(plain.is_halted(Market::CnA));
    }
}
