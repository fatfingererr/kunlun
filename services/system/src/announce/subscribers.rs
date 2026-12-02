//! The subscribers of announcements on the system listener (K25: kunlun-dispatch) and what each
//! acknowledged.
//!
//! - A subscriber is indexed by its `ChannelId`, which survives its reconnects; a subscription
//!   (again after every reconnect) replaces its push target, and every inbound message of the
//!   channel moves the target to the connection that carried it.
//! - Every set push is remembered with its `set_rev`, time and attempts; a subscriber that has not
//!   acknowledged the current set within the repush interval gets it again, at most three more
//!   times. Instant pushes are not repeated.
//! - A failed push removes the subscriber; it subscribes again after reconnecting.
//! - Acknowledgments wake the requests waiting for them ([`Subscribers::wait_set`],
//!   [`Subscribers::wait_flash`]).

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use kunlun_common::announce::{AnnounceAck, DispatchDelivery};
use kunlun_common::redundant_tcp_server::SessionPushHandle;
use kunlun_common::uds_mux_protocol::ChannelId;
use tokio::sync::watch;
use tokio::time::Instant;
use tracing::info;

/// Repushes of a set after the first push.
pub const MAX_REPUSHES: u32 = 3;
/// Instant pushes remembered per subscriber.
const FLASH_ACKS_KEPT: usize = 64;

/// An acknowledgment as remembered.
#[derive(Debug, Clone, Copy)]
struct Acked {
    seq: u64,
    sessions: u64,
    at: Instant,
}

struct Subscriber {
    service: String,
    peer: SocketAddr,
    push: Arc<SessionPushHandle>,
    /// `set_rev`, time and attempts of the newest set push.
    pushed: Option<(u64, Instant, u32)>,
    /// Newest set acknowledged.
    set_ack: Option<Acked>,
    /// Instant pushes acknowledged.
    flash_acks: VecDeque<Acked>,
}

/// One push to make.
pub struct Target {
    /// Subscriber channel.
    pub channel_id: ChannelId,
    /// Its service.
    pub service: String,
    /// Where to push.
    pub push: Arc<SessionPushHandle>,
    /// The attempt (1 for the first push of a set).
    pub attempt: u32,
}

/// What one subscriber looks like for `/ready` and `/admin/announcements`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SubscriberView {
    /// Service.
    pub service: String,
    /// Address.
    pub peer: String,
    /// Newest set acknowledged.
    pub acked_set_rev: Option<u64>,
    /// Sessions of that acknowledgment.
    pub sessions: Option<u64>,
}

/// The subscribers.
pub struct Subscribers {
    subs: Mutex<HashMap<ChannelId, Subscriber>>,
    acks: watch::Sender<u64>,
}

impl Default for Subscribers {
    fn default() -> Self {
        Self {
            subs: Mutex::new(HashMap::new()),
            acks: watch::channel(0).0,
        }
    }
}

impl Subscribers {
    fn lock(&self) -> MutexGuard<'_, HashMap<ChannelId, Subscriber>> {
        self.subs.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Registers (or replaces) the subscription of `channel_id`.
    pub fn register(&self, channel_id: ChannelId, service: &str, peer: SocketAddr, push: Arc<SessionPushHandle>) {
        let replaced = self
            .lock()
            .insert(
                channel_id,
                Subscriber {
                    service: service.to_string(),
                    peer,
                    push,
                    pushed: None,
                    set_ack: None,
                    flash_acks: VecDeque::new(),
                },
            )
            .is_some();
        info!(
            "system.announce: subscribe svc={service} cid={} peer=\"{peer}\" replaced={replaced}",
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
                "system.announce: subscriber.removed svc={} cid={}",
                s.service,
                channel_id.short_hex()
            );
        }
    }

    /// Subscribers connected now.
    pub fn count(&self) -> usize {
        self.lock().len()
    }

    /// Every subscriber, for a push of a new set or an instant announcement.
    pub fn all(&self) -> Vec<Target> {
        self.lock()
            .iter()
            .map(|(cid, s)| Target {
                channel_id: *cid,
                service: s.service.clone(),
                push: s.push.clone(),
                attempt: 1,
            })
            .collect()
    }

    /// One subscriber, for the set after its subscription.
    pub fn one(&self, channel_id: &ChannelId) -> Option<Target> {
        self.lock().get(channel_id).map(|s| Target {
            channel_id: *channel_id,
            service: s.service.clone(),
            push: s.push.clone(),
            attempt: 1,
        })
    }

    /// Notes a push of set `set_rev`.
    pub fn mark_pushed(&self, channel_id: &ChannelId, set_rev: u64, attempt: u32, at: Instant) {
        if let Some(s) = self.lock().get_mut(channel_id) {
            s.pushed = Some((set_rev, at, attempt));
        }
    }

    /// The subscribers that have not acknowledged `set_rev` within `interval` of its last push and
    /// have repushes left, each with its next attempt.
    pub fn due_repush(&self, set_rev: u64, interval: Duration, now: Instant) -> Vec<Target> {
        self.lock()
            .iter()
            .filter(|(_, s)| s.set_ack.is_none_or(|a| a.seq < set_rev))
            .filter_map(|(cid, s)| match s.pushed {
                Some((rev, at, attempt))
                    if rev == set_rev && attempt <= MAX_REPUSHES && now.saturating_duration_since(at) >= interval =>
                {
                    Some(Target {
                        channel_id: *cid,
                        service: s.service.clone(),
                        push: s.push.clone(),
                        attempt: attempt + 1,
                    })
                }
                _ => None,
            })
            .collect()
    }

    /// Records an acknowledgment from `channel_id` of a push of `boot` (others are outdated and
    /// ignored); returns whether it was taken.
    pub fn on_ack(&self, channel_id: &ChannelId, boot: &str, ack: &AnnounceAck) -> bool {
        if ack.boot() != boot {
            return false;
        }
        let now = Instant::now();
        {
            let mut g = self.lock();
            let Some(s) = g.get_mut(channel_id) else {
                return false;
            };
            match ack {
                AnnounceAck::Set { set_rev, sessions, .. } => {
                    if s.set_ack.is_none_or(|a| a.seq <= *set_rev) {
                        s.set_ack = Some(Acked {
                            seq: *set_rev,
                            sessions: *sessions,
                            at: now,
                        });
                    }
                }
                AnnounceAck::Flash {
                    flash_seq, sessions, ..
                } => {
                    s.flash_acks.push_back(Acked {
                        seq: *flash_seq,
                        sessions: *sessions,
                        at: now,
                    });
                    while s.flash_acks.len() > FLASH_ACKS_KEPT {
                        s.flash_acks.pop_front();
                    }
                }
            }
        }
        self.acks.send_modify(|n| *n += 1);
        true
    }

    async fn wait(
        &self,
        targets: &[ChannelId],
        pushed_at: Instant,
        timeout: Duration,
        found: impl Fn(&Subscriber) -> Option<Acked>,
    ) -> Vec<DispatchDelivery> {
        let deadline = pushed_at + timeout;
        let mut rx = self.acks.subscribe();
        loop {
            let got: Vec<(ChannelId, DispatchDelivery)> = {
                let g = self.lock();
                targets
                    .iter()
                    .filter_map(|cid| {
                        let s = g.get(cid)?;
                        let a = found(s)?;
                        let ms =
                            u64::try_from(a.at.saturating_duration_since(pushed_at).as_millis()).unwrap_or(u64::MAX);
                        Some((
                            *cid,
                            DispatchDelivery {
                                service: s.service.clone(),
                                sessions: a.sessions,
                                acked_ms: ms,
                            },
                        ))
                    })
                    .collect()
            };
            let all_in = got.len() == targets.len();
            if all_in || Instant::now() >= deadline {
                return got.into_iter().map(|(_, d)| d).collect();
            }
            if tokio::time::timeout_at(deadline, rx.changed()).await.is_err() {
                continue;
            }
        }
    }

    /// Waits (until `pushed_at + timeout`) for `targets` to acknowledge set `set_rev` or a newer
    /// one; returns the acknowledgments that came.
    pub async fn wait_set(
        &self,
        targets: &[ChannelId],
        set_rev: u64,
        pushed_at: Instant,
        timeout: Duration,
    ) -> Vec<DispatchDelivery> {
        self.wait(targets, pushed_at, timeout, |s| s.set_ack.filter(|a| a.seq >= set_rev))
            .await
    }

    /// Waits for `targets` to acknowledge instant push `flash_seq`.
    pub async fn wait_flash(
        &self,
        targets: &[ChannelId],
        flash_seq: u64,
        pushed_at: Instant,
        timeout: Duration,
    ) -> Vec<DispatchDelivery> {
        self.wait(targets, pushed_at, timeout, |s| {
            s.flash_acks.iter().rev().find(|a| a.seq == flash_seq).copied()
        })
        .await
    }

    /// The subscribers as shown.
    pub fn views(&self) -> Vec<SubscriberView> {
        let mut out: Vec<SubscriberView> = self
            .lock()
            .values()
            .map(|s| SubscriberView {
                service: s.service.clone(),
                peer: s.peer.to_string(),
                acked_set_rev: s.set_ack.map(|a| a.seq),
                sessions: s.set_ack.map(|a| a.sessions),
            })
            .collect();
        out.sort_by(|a, b| (&a.service, &a.peer).cmp(&(&b.service, &b.peer)));
        out
    }
}
