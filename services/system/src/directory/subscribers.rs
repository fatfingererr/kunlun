//! The directory's subscribers on the system listener (K25 dispatch, K7 account, K26 position)
//! and what each of them acknowledged.
//!
//! - A subscriber is indexed by its `ChannelId`, which survives its reconnects; a subscription
//!   (again after every reconnect) replaces the push target and names what it last applied.
//! - A view is behind when neither the subscription nor an acknowledgment covers the current
//!   generation: the current push goes out, and again every `resend_unacked_ms` until an
//!   acknowledgment (`applied`, `stale` or `rejected`) of that generation or a newer one arrives.
//! - A failed push removes the subscriber; it subscribes again after reconnecting.
//! - The newest acknowledgment of every (consumer, view) is kept for `directory.status`, also
//!   while the consumer is disconnected.
//! - A risk publication pushes only `trading`; a subscriber of `auth` or `funding` that does not
//!   hold the publication those views were carried from yet gets this publication's copy of them
//!   (the same entries under the newer generation).
//! - The newest generation of each view a consumer applied (an `applied` or `stale`
//!   acknowledgment, or what a subscription names) is kept apart: the risk baseline waits for the
//!   position service to apply the day's `funding` view.

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use kunlun_common::directory::{AckStatus, DirectoryAck, DirectoryView, SubscribeDirectory, ViewDigests};
use kunlun_common::manager::model::ConsumerStatus;
use kunlun_common::redundant_tcp_server::SessionPushHandle;
use kunlun_common::uds_mux_protocol::ChannelId;
use tokio::time::Instant;
use tracing::info;

use super::publication::Publication;

struct Subscriber {
    service: String,
    views: Vec<DirectoryView>,
    peer: SocketAddr,
    push: Arc<SessionPushHandle>,
    /// Applied generation and digest named by the subscription.
    applied: BTreeMap<DirectoryView, (u64, String)>,
    /// Newest generation acknowledged since the subscription.
    acked: BTreeMap<DirectoryView, u64>,
    /// Generation and time of the last push.
    pushed: BTreeMap<DirectoryView, (u64, Instant)>,
}

impl Subscriber {
    fn covers(&self, view: DirectoryView, generation: u64, digest: &str) -> bool {
        if self.acked.get(&view).is_some_and(|g| *g >= generation) {
            return true;
        }
        match self.applied.get(&view) {
            Some((g, _)) if *g > generation => true,
            Some((g, d)) => *g == generation && d == digest,
            None => false,
        }
    }
}

/// One push to make.
pub struct PushTarget {
    /// Subscriber channel.
    pub channel_id: ChannelId,
    /// Its service.
    pub service: String,
    /// The view.
    pub view: DirectoryView,
    /// Where to push.
    pub push: Arc<SessionPushHandle>,
}

/// Whether `s` needs `view` of `current`: a pushed view it does not cover, or a view a risk
/// publication carries over whose source it does not cover.
fn wanted(s: &Subscriber, view: DirectoryView, current: &Publication, digests: &ViewDigests) -> bool {
    let generation = if current.pushed_views().contains(&view) {
        current.generation()
    } else {
        match current.carried_from(view) {
            Some(g) => g,
            None => {
                return false;
            }
        }
    };
    !s.covers(view, generation, digests.get(view))
}

/// Subscribers and acknowledgments.
#[derive(Default)]
pub struct Subscribers {
    subs: Mutex<HashMap<ChannelId, Subscriber>>,
    consumers: Mutex<BTreeMap<(String, DirectoryView), ConsumerStatus>>,
    applied: Mutex<BTreeMap<(String, DirectoryView), u64>>,
}

impl Subscribers {
    fn lock(&self) -> MutexGuard<'_, HashMap<ChannelId, Subscriber>> {
        self.subs.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn lock_consumers(&self) -> MutexGuard<'_, BTreeMap<(String, DirectoryView), ConsumerStatus>> {
        self.consumers.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn note_applied(&self, consumer: &str, view: DirectoryView, generation: u64) {
        let mut applied = self.applied.lock().unwrap_or_else(|p| p.into_inner());
        let g = applied.entry((consumer.to_string(), view)).or_insert(0);
        *g = (*g).max(generation);
    }

    /// The newest generation of `view` a consumer applied (by an acknowledgment `applied` or
    /// `stale`, or as its subscription named), over every consumer of the view.
    pub fn applied_generation(&self, view: DirectoryView) -> Option<u64> {
        self.applied
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter(|((_, v), _)| *v == view)
            .map(|(_, g)| *g)
            .max()
    }

    /// Registers (or replaces) the subscription of `channel_id`.
    pub fn register(
        &self,
        channel_id: ChannelId,
        sub: &SubscribeDirectory,
        peer: SocketAddr,
        push: Arc<SessionPushHandle>,
    ) {
        let applied = sub
            .applied
            .iter()
            .map(|a| (a.view, (a.generation, a.digest.clone())))
            .collect();
        for a in &sub.applied {
            self.note_applied(&sub.service, a.view, a.generation);
        }
        let replaced = self
            .lock()
            .insert(
                channel_id,
                Subscriber {
                    service: sub.service.clone(),
                    views: sub.views.clone(),
                    peer,
                    push,
                    applied,
                    acked: BTreeMap::new(),
                    pushed: BTreeMap::new(),
                },
            )
            .is_some();
        let mut consumers = self.lock_consumers();
        for v in &sub.views {
            consumers
                .entry((sub.service.clone(), *v))
                .or_insert_with(|| ConsumerStatus {
                    consumer: sub.service.clone(),
                    view: *v,
                    connected: true,
                    acked_generation: None,
                    status: None,
                    last_ack_us: None,
                    detail: None,
                });
        }
        let views: Vec<&str> = sub.views.iter().map(|v| v.as_str()).collect();
        info!(
            "system.directory: subscribe svc={} views={} applied={:?} cid={} peer=\"{peer}\" replaced={replaced}",
            sub.service,
            views.join(","),
            sub.applied.iter().map(|a| a.generation).collect::<Vec<_>>(),
            channel_id.short_hex()
        );
    }

    /// Moves the push target to the connection that carried a new message of `channel_id`.
    pub fn refresh_push(&self, channel_id: &ChannelId, peer: SocketAddr, push: &Arc<SessionPushHandle>) {
        if let Some(s) = self.lock().get_mut(channel_id) {
            if !Arc::ptr_eq(&s.push, push) {
                s.push = push.clone();
                s.peer = peer;
            }
        }
    }

    /// Removes a subscriber (after a failed push).
    pub fn remove(&self, channel_id: &ChannelId) {
        if let Some(s) = self.lock().remove(channel_id) {
            info!(
                "system.directory: subscriber.removed svc={} cid={}",
                s.service,
                channel_id.short_hex()
            );
        }
    }

    /// Records an acknowledgment from `channel_id` at `now_us`.
    pub fn on_ack(&self, channel_id: &ChannelId, ack: &DirectoryAck, now_us: i64) {
        if matches!(ack.status, AckStatus::Applied | AckStatus::Stale) {
            self.note_applied(&ack.consumer, ack.view, ack.generation);
        }
        if let Some(s) = self.lock().get_mut(channel_id) {
            let g = s.acked.entry(ack.view).or_insert(0);
            *g = (*g).max(ack.generation);
        }
        let mut consumers = self.lock_consumers();
        let entry = consumers
            .entry((ack.consumer.clone(), ack.view))
            .or_insert_with(|| ConsumerStatus {
                consumer: ack.consumer.clone(),
                view: ack.view,
                connected: false,
                acked_generation: None,
                status: None,
                last_ack_us: None,
                detail: None,
            });
        // An acknowledgment of an older push (a late or stale one) does not hide the newer one.
        if entry.acked_generation.is_none_or(|g| ack.generation >= g) {
            entry.acked_generation = Some(ack.generation);
            entry.status = Some(ack.status);
            entry.detail = ack.detail.clone();
        }
        entry.last_ack_us = Some(now_us);
    }

    /// The pushes `current` needs now: views of subscribers not covered by their subscription or
    /// an acknowledgment, never pushed this generation or pushed longer than `resend` ago. Only
    /// the views the publication pushes count (an emergency one leaves `funding` alone), and the
    /// views a risk publication carries over for subscribers that lack their source.
    pub fn due(&self, current: &Publication, resend: Duration, now: Instant) -> Vec<PushTarget> {
        let generation = current.generation();
        let digests = current.digests();
        let mut out = Vec::new();
        for (cid, s) in self.lock().iter() {
            for v in &s.views {
                if !wanted(s, *v, current, &digests) {
                    continue;
                }
                let recent = s
                    .pushed
                    .get(v)
                    .is_some_and(|(g, at)| *g == generation && now.saturating_duration_since(*at) < resend);
                if !recent {
                    out.push(PushTarget {
                        channel_id: *cid,
                        service: s.service.clone(),
                        view: *v,
                        push: s.push.clone(),
                    });
                }
            }
        }
        out
    }

    /// Every subscribed view of every subscriber that `p` pushes, whatever it covers (a new
    /// publication).
    pub fn all_targets(&self, p: &Publication) -> Vec<PushTarget> {
        let pushed = p.pushed_views();
        self.lock()
            .iter()
            .flat_map(|(cid, s)| {
                s.views.iter().filter(|v| pushed.contains(v)).map(|v| PushTarget {
                    channel_id: *cid,
                    service: s.service.clone(),
                    view: *v,
                    push: s.push.clone(),
                })
            })
            .collect()
    }

    /// The views of one subscriber that `current` needs to reach.
    pub fn due_for(&self, channel_id: &ChannelId, current: &Publication) -> Vec<PushTarget> {
        let digests = current.digests();
        self.lock()
            .get(channel_id)
            .map(|s| {
                s.views
                    .iter()
                    .filter(|v| wanted(s, **v, current, &digests))
                    .map(|v| PushTarget {
                        channel_id: *channel_id,
                        service: s.service.clone(),
                        view: *v,
                        push: s.push.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Notes a push of `generation`.
    pub fn mark_pushed(&self, channel_id: &ChannelId, view: DirectoryView, generation: u64, now: Instant) {
        if let Some(s) = self.lock().get_mut(channel_id) {
            s.pushed.insert(view, (generation, now));
        }
    }

    /// Subscribers connected now.
    pub fn count(&self) -> usize {
        self.lock().len()
    }

    /// The consumers as `directory.status` shows them.
    pub fn statuses(&self) -> Vec<ConsumerStatus> {
        let connected: Vec<(String, DirectoryView, SocketAddr)> = self
            .lock()
            .values()
            .flat_map(|s| s.views.iter().map(|v| (s.service.clone(), *v, s.peer)))
            .collect();
        self.lock_consumers()
            .values()
            .map(|c| {
                let mut c = c.clone();
                c.connected = connected.iter().any(|(svc, v, _)| *svc == c.consumer && *v == c.view);
                c
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap as Map;

    use super::*;
    use kunlun_common::directory::{AckStatus, AppliedView, PublishReason};

    use crate::directory::publication::PublicationMeta;

    fn publication(generation: u64) -> Publication {
        let meta = PublicationMeta {
            generation,
            published_us: 1,
            reason: PublishReason::Manual,
            base_generation: None,
            actor_user_id: None,
            ledger_hwm: 0,
            effective_days: Map::new(),
        };
        Publication::build(meta, vec![], vec![], vec![]).unwrap()
    }

    fn ack(generation: u64, status: AckStatus) -> DirectoryAck {
        DirectoryAck {
            generation,
            view: DirectoryView::Auth,
            consumer: "kunlun-dispatch".into(),
            status,
            digest: String::new(),
            detail: None,
            txn_results: vec![],
        }
    }

    /// A push handle of a server without connections (pushes fail; nothing here pushes).
    async fn handle() -> Arc<SessionPushHandle> {
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let server = kunlun_common::redundant_tcp_server::RedundantTcpServer::bind("127.0.0.1:0", tx, 1, 1, "system  ")
            .await
            .unwrap();
        let addr = server.local_addr();
        let client = kunlun_common::system_redundant_client::SystemClient::spawn(
            addr.to_string(),
            "dispatch",
            kunlun_common::redundant_channel_config::RedundantChannelTomlRoot::default().resolve("system"),
        );
        assert!(
            client.wait_for_slot_up(std::time::Duration::from_secs(10)).await,
            "the test client connects"
        );
        let _ = client.send_heartbeat(b"x").await;
        let inbound = tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv())
            .await
            .expect("a message from the test client")
            .unwrap();
        std::mem::forget(server);
        inbound.push_handle
    }

    #[tokio::test]
    async fn views_stay_due_until_acknowledged_and_resend_after_the_interval() {
        let subs = Subscribers::default();
        let cid = ChannelId::from_bytes([7; 16]);
        let peer: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        let p3 = publication(3);
        let sub = SubscribeDirectory::new("kunlun-dispatch", vec![DirectoryView::Auth], vec![]);
        subs.register(cid, &sub, peer, handle().await);
        let t0 = Instant::now();
        assert_eq!(subs.due(&p3, Duration::from_secs(30), t0).len(), 1, "never pushed");
        subs.mark_pushed(&cid, DirectoryView::Auth, 3, t0);
        assert!(subs
            .due(&p3, Duration::from_secs(30), t0 + Duration::from_secs(29))
            .is_empty());
        assert_eq!(
            subs.due(&p3, Duration::from_secs(30), t0 + Duration::from_secs(30))
                .len(),
            1,
            "resent after the interval"
        );
        subs.on_ack(&cid, &ack(3, AckStatus::Rejected), 5);
        assert!(
            subs.due(&p3, Duration::from_secs(30), t0 + Duration::from_secs(60))
                .is_empty(),
            "a rejection is an answer too"
        );
        assert_eq!(subs.due(&publication(4), Duration::from_secs(30), t0).len(), 1);
        let st = subs.statuses();
        assert_eq!(st.len(), 1);
        assert_eq!(
            (st[0].acked_generation, st[0].status, st[0].connected, st[0].last_ack_us),
            (Some(3), Some(AckStatus::Rejected), true, Some(5))
        );
        // A stale acknowledgment of an old push does not hide the newer one.
        subs.on_ack(&cid, &ack(4, AckStatus::Applied), 6);
        subs.on_ack(&cid, &ack(2, AckStatus::Stale), 7);
        let st = subs.statuses();
        assert_eq!(
            (st[0].acked_generation, st[0].status),
            (Some(4), Some(AckStatus::Applied))
        );
        subs.remove(&cid);
        assert_eq!(subs.count(), 0);
        assert!(!subs.statuses()[0].connected, "kept while disconnected");
    }

    #[tokio::test]
    async fn a_risk_publication_reaches_trading_and_only_the_consumers_behind_on_the_rest() {
        use kunlun_common::directory::AppliedView;
        let subs = Subscribers::default();
        let peer: SocketAddr = "127.0.0.1:5002".parse().unwrap();
        let h = handle().await;
        let p5 = publication(5);
        let meta = PublicationMeta {
            generation: 6,
            published_us: 2,
            reason: PublishReason::Risk,
            base_generation: Some(5),
            actor_user_id: None,
            ledger_hwm: 0,
            effective_days: Map::new(),
        };
        let p6 = Publication::build(meta, vec![], vec![], vec![]).unwrap();
        let (account, dispatch, position, late) = (
            ChannelId::from_bytes([10; 16]),
            ChannelId::from_bytes([11; 16]),
            ChannelId::from_bytes([12; 16]),
            ChannelId::from_bytes([13; 16]),
        );
        subs.register(
            account,
            &SubscribeDirectory::new("kunlun-account", vec![DirectoryView::Trading], vec![]),
            peer,
            h.clone(),
        );
        subs.register(
            dispatch,
            &SubscribeDirectory::new("kunlun-dispatch", vec![DirectoryView::Auth], vec![]),
            peer,
            h.clone(),
        );
        subs.register(
            position,
            &SubscribeDirectory::new("kunlun-position", vec![DirectoryView::Funding], vec![]),
            peer,
            h.clone(),
        );
        let funding_ack = |g: u64, status: AckStatus| DirectoryAck {
            generation: g,
            view: DirectoryView::Funding,
            consumer: "kunlun-position".into(),
            status,
            digest: String::new(),
            detail: None,
            txn_results: vec![],
        };
        subs.on_ack(
            &dispatch,
            &DirectoryAck {
                view: DirectoryView::Auth,
                ..ack(5, AckStatus::Applied)
            },
            1,
        );
        subs.on_ack(&position, &funding_ack(5, AckStatus::Applied), 1);
        assert_eq!(subs.applied_generation(DirectoryView::Funding), Some(5));
        // The new publication goes to trading only; the consumers holding generation 5 need
        // nothing else.
        let all: Vec<DirectoryView> = subs.all_targets(&p6).iter().map(|t| t.view).collect();
        assert_eq!(all, [DirectoryView::Trading]);
        let due: Vec<(ChannelId, DirectoryView)> = subs
            .due(&p6, Duration::from_secs(1), Instant::now())
            .iter()
            .map(|t| (t.channel_id, t.view))
            .collect();
        assert_eq!(due, [(account, DirectoryView::Trading)]);
        // A consumer that never got generation 5 gets the risk publication's copy of its view.
        subs.register(
            late,
            &SubscribeDirectory::new(
                "kunlun-position",
                vec![DirectoryView::Funding],
                vec![AppliedView {
                    view: DirectoryView::Funding,
                    generation: 4,
                    digest: "sha256:old".into(),
                }],
            ),
            peer,
            h.clone(),
        );
        assert_eq!(
            subs.due_for(&late, &p6).iter().map(|t| t.view).collect::<Vec<_>>(),
            [DirectoryView::Funding]
        );
        // One that names generation 5 with its digest does not.
        subs.register(
            late,
            &SubscribeDirectory::new(
                "kunlun-position",
                vec![DirectoryView::Funding],
                vec![AppliedView {
                    view: DirectoryView::Funding,
                    generation: 5,
                    digest: p5.digests().funding,
                }],
            ),
            peer,
            h,
        );
        assert!(subs.due_for(&late, &p6).is_empty());
        // A rejection does not count as applied; a stale answer does.
        subs.on_ack(&position, &funding_ack(9, AckStatus::Rejected), 2);
        assert_eq!(subs.applied_generation(DirectoryView::Funding), Some(5));
        subs.on_ack(&position, &funding_ack(7, AckStatus::Stale), 3);
        assert_eq!(subs.applied_generation(DirectoryView::Funding), Some(7));
        assert_eq!(subs.applied_generation(DirectoryView::Auth), Some(5));
        assert_eq!(subs.applied_generation(DirectoryView::Trading), None);
    }

    #[tokio::test]
    async fn a_subscription_naming_the_current_generation_needs_no_push() {
        let subs = Subscribers::default();
        let cid = ChannelId::from_bytes([8; 16]);
        let p5 = publication(5);
        let digest = p5.digests().auth;
        let peer: SocketAddr = "127.0.0.1:5001".parse().unwrap();
        let h = handle().await;
        subs.register(
            cid,
            &SubscribeDirectory::new(
                "kunlun-dispatch",
                vec![DirectoryView::Auth],
                vec![AppliedView {
                    view: DirectoryView::Auth,
                    generation: 5,
                    digest,
                }],
            ),
            peer,
            h.clone(),
        );
        assert!(subs.due_for(&cid, &p5).is_empty());
        // Same generation, another digest: pushed (the consumer rejects it and says so).
        subs.register(
            cid,
            &SubscribeDirectory::new(
                "kunlun-dispatch",
                vec![DirectoryView::Auth],
                vec![AppliedView {
                    view: DirectoryView::Auth,
                    generation: 5,
                    digest: "sha256:x".into(),
                }],
            ),
            peer,
            h.clone(),
        );
        assert_eq!(subs.due_for(&cid, &p5).len(), 1);
        // Ahead of kunlun-system: nothing.
        subs.register(
            cid,
            &SubscribeDirectory::new(
                "kunlun-dispatch",
                vec![DirectoryView::Auth],
                vec![AppliedView {
                    view: DirectoryView::Auth,
                    generation: 6,
                    digest: "sha256:y".into(),
                }],
            ),
            peer,
            h.clone(),
        );
        assert!(subs.due_for(&cid, &p5).is_empty());
        assert_eq!(subs.all_targets(&p5).len(), 1);
        // An emergency publication is not pushed to the funding view.
        let position = ChannelId::from_bytes([9; 16]);
        subs.register(
            position,
            &SubscribeDirectory::new("kunlun-position", vec![DirectoryView::Funding], vec![]),
            peer,
            h,
        );
        let meta = PublicationMeta {
            generation: 7,
            published_us: 1,
            reason: PublishReason::Emergency,
            base_generation: Some(6),
            actor_user_id: None,
            ledger_hwm: 0,
            effective_days: Map::new(),
        };
        let p7 = Publication::build(meta, vec![], vec![], vec![]).unwrap();
        assert_eq!(subs.all_targets(&p7).len(), 1);
        assert!(
            subs.due_for(&position, &p7).is_empty()
                && subs
                    .due(&p7, Duration::from_secs(1), Instant::now())
                    .iter()
                    .all(|t| t.view != DirectoryView::Funding)
        );
        assert_eq!(subs.due_for(&position, &p5).len(), 1);
    }
}
