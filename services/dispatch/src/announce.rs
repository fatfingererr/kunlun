//! System announcements of kunlun-system (K25, `[announcements] enabled` with `[directory]
//! enabled`, on the same connection), sent to every client session as `Notification` kind 8.
//!
//! | Step | What |
//! |---|---|
//! | Subscribe | `subscribe_announcements` at `[directory] system_addr`, again after every reconnect; refused (announcements off, or a kunlun-system without them): again after `resubscribe_refused_ms` or the next reconnect; no answer: again with a growing wait up to 30 s |
//! | Set (`0x08` `set`) | a set of a new `boot`, or of a higher `set_rev` within one, replaces the one held: an item that is new or has a higher `rev` and is `active` goes to every session; an `ended` item whose key is held `active` goes to every session (the end); an `ended` item not held is only kept; an item that left the set is not sent anything (its window is over, clients drop it by `end_ms`). An older set changes nothing |
//! | Instant (`0x08` `flash`) | goes to every session, is not kept |
//! | Acknowledge (`0x09`) | every push, also an older set (with zeros): the sessions it was queued for and the items sent |
//! | Login | after the login response and before the first upstream message, every item held whose `end_ms` is still ahead (active ones and tombstones) is sent to the new session, by start |
//!
//! The text of a notification is the item's JSON as kunlun-system sent it (members this version
//! does not know included), at most 4096 bytes; a longer one is not sent. Nothing is kept on disk:
//! after a restart dispatch holds nothing until kunlun-system's next set, which follows the
//! subscription at once.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use bytes::Bytes;
use kunlun_common::announce::{
    AnnounceAck, AnnouncePush, AnnounceSubscribe, AnnounceSubscribeAnswer, AnnouncementWire, ItemState, MAX_WIRE_BYTES,
};
use kunlun_common::backoff::ExponentialBackoff;
use kunlun_common::redundant_channel::ServerPushHandler;
use kunlun_common::system_redundant_client::SystemClient;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::metrics::Metrics;
use crate::session::{SessionHandle, SessionTable};
use crate::tcp::reject::{announcement_frame, now_ms};

/// Service name of the subscription and the acknowledgments.
pub const SERVICE: &str = "kunlun-dispatch";
/// Longest wait between subscriptions that got no answer.
const MAX_RETRY: Duration = Duration::from_secs(30);

/// One item held.
#[derive(Debug, Clone)]
struct Held {
    id: u64,
    rev: u32,
    state: ItemState,
    start_ms: Option<i64>,
    end_ms: Option<i64>,
    frame: Bytes,
}

#[derive(Debug, Default)]
struct HubState {
    boot: Option<String>,
    set_rev: u64,
    held: HashMap<(u64, Option<String>), Held>,
    last_flash: Option<(String, u64)>,
}

/// The announcements held and their delivery to the sessions.
pub struct AnnounceHub {
    sessions: Arc<SessionTable>,
    metrics: Arc<Metrics>,
    state: Mutex<HubState>,
    subscribed: AtomicBool,
}

/// An item of a push read for delivery: its wire fields and the frame of its JSON text.
fn prepare(v: &Value) -> Result<(AnnouncementWire, Bytes), String> {
    let w = AnnouncementWire::from_value(v)?;
    let text = serde_json::to_string(v).map_err(|e| e.to_string())?;
    if text.len() > MAX_WIRE_BYTES {
        return Err(format!(
            "announcement {} is {} bytes; at most {MAX_WIRE_BYTES} are sent",
            w.id,
            text.len()
        ));
    }
    let ts = u64::try_from(
        w.start_ms
            .unwrap_or_else(|| i64::try_from(now_ms()).unwrap_or(0))
            .max(0),
    )
    .unwrap_or(0);
    let frame = announcement_frame(ts, &text).ok_or_else(|| format!("announcement {} does not encode", w.id))?;
    Ok((w, frame))
}

impl AnnounceHub {
    /// A hub delivering to `sessions`.
    pub fn new(sessions: Arc<SessionTable>, metrics: Arc<Metrics>) -> Arc<Self> {
        Arc::new(Self {
            sessions,
            metrics,
            state: Mutex::new(HubState::default()),
            subscribed: AtomicBool::new(false),
        })
    }

    fn lock(&self) -> MutexGuard<'_, HubState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Whether kunlun-system accepted the subscription on the current connection.
    pub fn is_subscribed(&self) -> bool {
        self.subscribed.load(Ordering::Acquire)
    }

    fn set_subscribed(&self, v: bool) {
        self.subscribed.store(v, Ordering::Release);
    }

    /// Items held now.
    pub fn held_count(&self) -> usize {
        self.lock().held.len()
    }

    /// Delivers `frames` to every session; returns the sessions that took at least one.
    fn broadcast(&self, frames: &[Bytes]) -> u64 {
        if frames.is_empty() {
            return 0;
        }
        let mut sessions = 0;
        for s in self.sessions.all() {
            let took = frames.iter().filter(|f| s.deliver((*f).clone())).count();
            if took > 0 {
                sessions += 1;
                self.metrics.add(&self.metrics.downlink_frames, took as u64);
            }
        }
        sessions
    }

    /// Handles one push (`0x08`, with or without its first byte); returns its acknowledgment.
    pub fn on_push(&self, payload: &[u8]) -> Result<AnnounceAck, String> {
        match AnnouncePush::<Value>::from_payload(payload)? {
            AnnouncePush::Set {
                boot, set_rev, items, ..
            } => Ok(self.on_set(boot, set_rev, &items)),
            AnnouncePush::Flash {
                boot, flash_seq, item, ..
            } => Ok(self.on_flash(boot, flash_seq, &item)),
        }
    }

    fn on_set(&self, boot: String, set_rev: u64, items: &[Value]) -> AnnounceAck {
        let (new_frames, ended_frames) = {
            let mut st = self.lock();
            let fresh = st.boot.as_deref() != Some(boot.as_str()) || set_rev > st.set_rev;
            if !fresh {
                debug!(
                    "dispatch.announce: set.stale boot={boot} set_rev={set_rev} held_rev={}",
                    st.set_rev
                );
                return AnnounceAck::Set {
                    boot,
                    set_rev,
                    service: SERVICE.into(),
                    sessions: 0,
                    new_items: 0,
                    ended_items: 0,
                };
            }
            let mut next = HashMap::new();
            let mut new_frames: Vec<(i64, u64, Bytes)> = Vec::new();
            let mut ended_frames: Vec<(i64, u64, Bytes)> = Vec::new();
            for v in items {
                let (w, frame) = match prepare(v) {
                    Ok(x) => x,
                    Err(e) => {
                        warn!("dispatch.announce: item.skipped boot={boot} set_rev={set_rev} err=\"{e}\"");
                        continue;
                    }
                };
                let key = w.key();
                let order = (w.start_ms.unwrap_or(0), w.id);
                match (w.state, st.held.get(&key)) {
                    (ItemState::Active, Some(h)) if h.state == ItemState::Active && h.rev >= w.rev => {}
                    (ItemState::Active, _) => new_frames.push((order.0, order.1, frame.clone())),
                    (ItemState::Ended, Some(h)) if h.state == ItemState::Active && w.rev > h.rev => {
                        ended_frames.push((order.0, order.1, frame.clone()))
                    }
                    (ItemState::Ended, _) => {}
                }
                next.insert(
                    key,
                    Held {
                        id: w.id,
                        rev: w.rev,
                        state: w.state,
                        start_ms: w.start_ms,
                        end_ms: w.end_ms,
                        frame,
                    },
                );
            }
            info!(
                "dispatch.announce: set boot={boot} set_rev={set_rev} items={} new={} ended={} prev_rev={}",
                next.len(),
                new_frames.len(),
                ended_frames.len(),
                st.set_rev
            );
            st.held = next;
            st.boot = Some(boot.clone());
            st.set_rev = set_rev;
            (new_frames, ended_frames)
        };
        // New items and ends go out together, by start, then number.
        let mut all: Vec<(i64, u64, Bytes)> = new_frames.iter().chain(ended_frames.iter()).cloned().collect();
        all.sort_by_key(|(s, id, _)| (*s, *id));
        let all: Vec<Bytes> = all.into_iter().map(|(_, _, f)| f).collect();
        let sessions = self.broadcast(&all);
        self.metrics
            .add(&self.metrics.announce_set_frames, new_frames.len() as u64 * sessions);
        self.metrics.add(
            &self.metrics.announce_ended_frames,
            ended_frames.len() as u64 * sessions,
        );
        AnnounceAck::Set {
            boot,
            set_rev,
            service: SERVICE.into(),
            sessions,
            new_items: new_frames.len() as u64,
            ended_items: ended_frames.len() as u64,
        }
    }

    fn on_flash(&self, boot: String, flash_seq: u64, item: &Value) -> AnnounceAck {
        let zero = |boot: String| AnnounceAck::Flash {
            boot,
            flash_seq,
            service: SERVICE.into(),
            sessions: 0,
        };
        {
            let mut st = self.lock();
            if st
                .last_flash
                .as_ref()
                .is_some_and(|(b, s)| *b == boot && *s >= flash_seq)
            {
                debug!("dispatch.announce: flash.repeated boot={boot} flash_seq={flash_seq}");
                return zero(boot);
            }
            st.last_flash = Some((boot.clone(), flash_seq));
        }
        let frame = match prepare(item) {
            Ok((w, f)) => {
                info!("dispatch.announce: flash boot={boot} flash_seq={flash_seq} id={}", w.id);
                f
            }
            Err(e) => {
                warn!("dispatch.announce: flash.skipped boot={boot} flash_seq={flash_seq} err=\"{e}\"");
                return zero(boot);
            }
        };
        let sessions = self.broadcast(&[frame]);
        self.metrics.add(&self.metrics.announce_flash_frames, sessions);
        AnnounceAck::Flash {
            boot,
            flash_seq,
            service: SERVICE.into(),
            sessions,
        }
    }

    /// Sends a session that just logged in every item whose `end_ms` is still ahead (active ones
    /// and tombstones), by start; returns how many.
    pub fn replay_to(&self, session: &SessionHandle) -> usize {
        let now = i64::try_from(now_ms()).unwrap_or(i64::MAX);
        let mut items: Vec<Held> = self
            .lock()
            .held
            .values()
            .filter(|h| h.end_ms.is_some_and(|e| e > now))
            .cloned()
            .collect();
        items.sort_by_key(|h| (h.start_ms.unwrap_or(0), h.id));
        let sent = items.iter().filter(|h| session.deliver(h.frame.clone())).count();
        if sent > 0 {
            self.metrics.add(&self.metrics.announce_replay_frames, sent as u64);
            self.metrics.add(&self.metrics.downlink_frames, sent as u64);
            debug!("dispatch.announce: replay session_id={} items={sent}", session.id());
        }
        sent
    }

    /// The `announcements` section of `/ready`.
    pub fn status(&self) -> Value {
        let st = self.lock();
        json!({
            "enabled": true,
            "subscribed": self.is_subscribed(),
            "boot": st.boot,
            "set_rev": st.set_rev,
            "held": st.held.len(),
        })
    }
}

/// Hands every announcement push to the worker, in arrival order.
struct PushQueue(mpsc::UnboundedSender<Vec<u8>>);

impl ServerPushHandler for PushQueue {
    fn handle(&self, _seq: u64, _status: u8, payload: Vec<u8>) {
        let _ = self.0.send(payload);
    }
}

/// How the subscription is kept.
#[derive(Debug, Clone, Copy)]
pub struct SubscribeSettings {
    /// Time to wait for the answer to a subscription.
    pub request_timeout: Duration,
    /// First wait after a subscription without an answer (doubled up to 30 s).
    pub retry_interval: Duration,
    /// Wait after a refused subscription (until the next reconnect at the latest).
    pub refused_wait: Duration,
}

/// Keeps `hub` subscribed at kunlun-system through `client` (again after every new connection)
/// and acknowledges every push.
pub fn spawn(client: Arc<SystemClient>, hub: Arc<AnnounceHub>, settings: SubscribeSettings) -> JoinHandle<()> {
    tokio::spawn(async move {
        let (tx, rx) = mpsc::unbounded_channel();
        let handler: Arc<dyn ServerPushHandler> = Arc::new(PushQueue(tx));
        tokio::join!(
            subscribe_loop(client.clone(), hub.clone(), handler, settings),
            push_loop(client, hub, rx)
        );
    })
}

async fn subscribe_once(
    client: &SystemClient,
    handler: &Arc<dyn ServerPushHandler>,
    timeout: Duration,
) -> Result<AnnounceSubscribeAnswer, String> {
    let body = AnnounceSubscribe::new(SERVICE).to_json().map_err(|e| e.to_string())?;
    let reply = client
        .subscribe_announcements(&body, handler.clone(), timeout)
        .await
        .map_err(|e| e.to_string())?;
    AnnounceSubscribeAnswer::from_reply(&reply)
}

async fn subscribe_loop(
    client: Arc<SystemClient>,
    hub: Arc<AnnounceHub>,
    handler: Arc<dyn ServerPushHandler>,
    s: SubscribeSettings,
) {
    let first = s.retry_interval.max(Duration::from_millis(50));
    let mut backoff = ExponentialBackoff::new(first, MAX_RETRY.max(first));
    let mut reconnects = client.subscribe_reconnects();
    loop {
        if !client.is_up().await {
            hub.set_subscribed(false);
            if reconnects.changed().await.is_err() {
                return;
            }
            continue;
        }
        reconnects.borrow_and_update();
        match subscribe_once(&client, &handler, s.request_timeout).await {
            Ok(a) if a.ok => {
                backoff.reset_to(first);
                hub.set_subscribed(true);
                info!(
                    "dispatch.announce: subscribed boot={} set_rev={}",
                    a.boot.as_deref().unwrap_or("-"),
                    a.set_rev.unwrap_or(0)
                );
                if reconnects.changed().await.is_err() {
                    return;
                }
                hub.set_subscribed(false);
            }
            Ok(a) => {
                hub.set_subscribed(false);
                warn!(
                    "dispatch.announce: subscribe.refused err=\"{}\" retry.ms={}",
                    a.error.as_deref().unwrap_or("refused"),
                    s.refused_wait.as_millis()
                );
                tokio::select! {
                    _ = tokio::time::sleep(s.refused_wait) => {}
                    r = reconnects.changed() => if r.is_err() {
                        return;
                    },
                }
            }
            Err(e) => {
                hub.set_subscribed(false);
                warn!(
                    "dispatch.announce: subscribe.failed err=\"{e}\" retry.ms={}",
                    backoff.current().as_millis()
                );
                backoff.sleep_and_advance().await;
            }
        }
    }
}

async fn push_loop(client: Arc<SystemClient>, hub: Arc<AnnounceHub>, mut rx: mpsc::UnboundedReceiver<Vec<u8>>) {
    while let Some(payload) = rx.recv().await {
        let ack = match hub.on_push(&payload) {
            Ok(a) => a,
            Err(e) => {
                warn!("dispatch.announce: push.invalid err=\"{e}\"");
                continue;
            }
        };
        let sent = match ack.to_json() {
            Ok(body) => client.send_announce_ack(&body).await.map_err(|e| e.to_string()),
            Err(e) => Err(e.to_string()),
        };
        if let Err(e) = sent {
            warn!("dispatch.announce: ack.failed err=\"{e}\"");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{SessionMeta, SessionOutbound, SessionTableConfig};
    use kunlun_common::wire::client::{decode_frame, Downstream};
    use kunlun_common::wire::link::SessionOrigin;

    struct Env {
        hub: Arc<AnnounceHub>,
        table: Arc<SessionTable>,
        _guards: Vec<crate::session::SessionGuard>,
    }

    fn env() -> Env {
        let table = SessionTable::new(SessionTableConfig {
            id_base: 1,
            queue_capacity: 64,
            slow_consumer_grace: Duration::from_millis(500),
        });
        Env {
            hub: AnnounceHub::new(table.clone(), Arc::new(Metrics::default())),
            table,
            _guards: Vec::new(),
        }
    }

    impl Env {
        fn session(&mut self, origin: SessionOrigin) -> (Arc<SessionHandle>, SessionOutbound) {
            let meta = SessionMeta {
                origin,
                full_account: "B0010000001".parse().unwrap(),
                peer: "127.0.0.1:5000".parse().unwrap(),
                user_id: String::new(),
                opened_ms: 1,
                rate_limit_per_sec: None,
            };
            let (guard, handle, out) = self.table.open(meta);
            self._guards.push(guard);
            (handle, out)
        }
    }

    fn item(id: u64, rev: u32, state: &str, end_ms: i64) -> Value {
        json!({"v": 1, "id": id, "rev": rev, "occ": null, "state": state, "flash": false, "code": 1001, "slug": "maintenance_upgrade",
               "cat": "maintenance", "sev": "warning", "start_ms": 1_000, "end_ms": end_ms, "params": {"minutes": "5"}, "texts": {"en": "back soon"}, "extra": "kept"})
    }

    fn set(boot: &str, set_rev: u64, items: Vec<Value>) -> Vec<u8> {
        AnnouncePush::<Value>::Set {
            boot: boot.into(),
            set_rev,
            now_ms: 1,
            items,
        }
        .payload()
        .unwrap()
    }

    /// The notifications queued for a session: (id, rev, state).
    async fn drain(out: &mut SessionOutbound) -> Vec<(u64, u64, String)> {
        let mut got = Vec::new();
        while let Ok(Some(frame)) = tokio::time::timeout(Duration::from_millis(100), out.recv()).await {
            let (raw, _) = decode_frame(&frame).unwrap().unwrap();
            let Downstream::Notification(n) = Downstream::from_raw(&raw).unwrap() else {
                panic!("not a notification")
            };
            assert_eq!((n.kind, n.market, n.ts_ms), (8, None, 1_000));
            let v: Value = serde_json::from_str(&n.text).unwrap();
            assert_eq!(v["extra"], "kept", "the JSON goes on as kunlun-system sent it");
            got.push((
                v["id"].as_u64().unwrap(),
                v["rev"].as_u64().unwrap(),
                v["state"].as_str().unwrap().to_string(),
            ));
        }
        got
    }

    fn far() -> i64 {
        i64::try_from(now_ms()).unwrap() + 3_600_000
    }

    #[tokio::test]
    async fn sets_send_new_items_and_ends_and_keep_tombstones_quietly() {
        let mut e = env();
        let (_a, mut a) = e.session(SessionOrigin::Relay);
        let (_b, mut b) = e.session(SessionOrigin::Dma);
        let ack = e
            .hub
            .on_push(&set("b1", 1, vec![item(17, 1, "active", far())]))
            .unwrap();
        assert_eq!(
            ack,
            AnnounceAck::Set {
                boot: "b1".into(),
                set_rev: 1,
                service: SERVICE.into(),
                sessions: 2,
                new_items: 1,
                ended_items: 0
            }
        );
        assert_eq!(drain(&mut a).await, [(17, 1, "active".to_string())]);
        assert_eq!(drain(&mut b).await, [(17, 1, "active".to_string())], "DMA sessions too");
        // The same item again: nothing; a tombstone of a held item: the end.
        let ack = e
            .hub
            .on_push(&set(
                "b1",
                2,
                vec![item(17, 1, "active", far()), item(18, 2, "ended", far())],
            ))
            .unwrap();
        assert!(
            matches!(
                ack,
                AnnounceAck::Set {
                    new_items: 0,
                    ended_items: 0,
                    sessions: 0,
                    ..
                }
            ),
            "{ack:?}: a tombstone not held is only kept"
        );
        assert!(drain(&mut a).await.is_empty());
        let ack = e
            .hub
            .on_push(&set(
                "b1",
                3,
                vec![item(17, 2, "ended", far()), item(18, 2, "ended", far())],
            ))
            .unwrap();
        assert!(
            matches!(
                ack,
                AnnounceAck::Set {
                    new_items: 0,
                    ended_items: 1,
                    sessions: 2,
                    ..
                }
            ),
            "{ack:?}"
        );
        assert_eq!(drain(&mut a).await, [(17, 2, "ended".to_string())]);
        // An older set changes nothing and is acknowledged with zeros.
        let ack = e
            .hub
            .on_push(&set("b1", 2, vec![item(19, 1, "active", far())]))
            .unwrap();
        assert!(matches!(
            ack,
            AnnounceAck::Set {
                set_rev: 2,
                new_items: 0,
                sessions: 0,
                ..
            }
        ));
        assert_eq!(e.hub.held_count(), 2);
        // Gone from the set: nothing sent.
        e.hub.on_push(&set("b1", 4, vec![])).unwrap();
        assert!(drain(&mut a).await.is_empty() && e.hub.held_count() == 0);
        // A new boot is taken whatever its set_rev; a revision of a held item is sent again.
        e.hub
            .on_push(&set("b1", 5, vec![item(20, 1, "active", far())]))
            .unwrap();
        drain(&mut a).await;
        let ack = e
            .hub
            .on_push(&set(
                "b2",
                1,
                vec![item(20, 2, "ended", far()), item(21, 1, "active", far())],
            ))
            .unwrap();
        assert!(
            matches!(
                ack,
                AnnounceAck::Set {
                    new_items: 1,
                    ended_items: 1,
                    ..
                }
            ),
            "{ack:?}"
        );
        assert_eq!(
            drain(&mut a).await,
            [(20, 2, "ended".to_string()), (21, 1, "active".to_string())]
        );
        assert_eq!(e.hub.status()["boot"], "b2");
    }

    #[tokio::test]
    async fn a_login_gets_what_lasts_tombstones_included_but_no_instant_one() {
        let mut e = env();
        e.hub
            .on_push(&set(
                "b1",
                1,
                vec![
                    item(17, 2, "ended", far()),
                    item(18, 1, "active", far()),
                    item(19, 1, "active", 2_000),
                ],
            ))
            .unwrap();
        let flash = AnnouncePush::<Value>::Flash {
            boot: "b1".into(),
            flash_seq: 1,
            now_ms: 1,
            item: item(30, 1, "active", far()),
        }
        .payload()
        .unwrap();
        let (_s, mut early) = e.session(SessionOrigin::Relay);
        let ack = e.hub.on_push(&flash).unwrap();
        assert_eq!(
            ack,
            AnnounceAck::Flash {
                boot: "b1".into(),
                flash_seq: 1,
                service: SERVICE.into(),
                sessions: 1
            }
        );
        assert_eq!(drain(&mut early).await, [(30, 1, "active".to_string())]);
        assert!(
            matches!(e.hub.on_push(&flash).unwrap(), AnnounceAck::Flash { sessions: 0, .. }),
            "a repeated instant push is not sent twice"
        );
        let (late, mut out) = e.session(SessionOrigin::Relay);
        assert_eq!(
            e.hub.replay_to(&late),
            2,
            "the active one and the tombstone; the one past its end and the instant one are not"
        );
        assert_eq!(
            drain(&mut out).await,
            [(17, 2, "ended".to_string()), (18, 1, "active".to_string())]
        );
    }

    #[tokio::test]
    async fn items_that_do_not_read_or_are_too_long_are_skipped() {
        let mut e = env();
        let (_s, mut out) = e.session(SessionOrigin::Relay);
        let mut long = item(2, 1, "active", far());
        long["texts"]["en"] = json!("x".repeat(5_000));
        let ack = e
            .hub
            .on_push(&set("b1", 1, vec![json!({"id": 1}), long, item(3, 1, "active", far())]))
            .unwrap();
        assert!(matches!(ack, AnnounceAck::Set { new_items: 1, .. }), "{ack:?}");
        assert_eq!(drain(&mut out).await, [(3, 1, "active".to_string())]);
        assert!(e.hub.on_push(b"not json").is_err());
    }
}
