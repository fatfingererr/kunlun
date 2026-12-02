//! K30: the off-hours queue's subscription at kunlun-quote (subscriber `account`), built on the
//! shared [`SubscriptionClient`]. It subscribes to no symbol and declares the `calendar` feature,
//! so the only thing it receives is kunlun-quote's A-share trading calendar. Started with
//! `[calendar] source = "quote"` while the queue is on and schedules the A-share market.
//!
//! ```text
//! calendar_link --[0x15] sync of no symbol, features ["calendar"] (channel account_quote)--> kunlun-quote
//! kunlun-quote --calendar in the answer, [0x16] calendar pushes--> SubscriptionClient --> calendar_link
//! calendar_link --OffHoursQueue::apply_calendar--> schedules swapped, release task woken
//!               --CalendarCache::store--> {[account] data_dir}/{[calendar] cache_dir}/cna.json
//! ```
//!
//! | Event | Action |
//! |---|---|
//! | calendar (right after an answer, or pushed on a change) | checked ([`CalendarSnapshot::validate`]), applied to the queue whatever its version, cached |
//! | answer | link up |
//! | request failed or timed out | link down; the calendar in use stays |
//! | request refused (for example `account` missing from kunlun-quote's allowlist, E2207) | warning, link down; the calendar in use stays |
//! | other events | ignored (no symbol is subscribed) |
//!
//! kunlun-quote answers with no calendar while it has none (version 0); the queue then keeps the
//! cached calendar or the holiday file. The client delivers a calendar only when its `sha256`
//! differs from the last one it delivered, and always the first one after a start.
//!
//! Logs (target `account.calendar`): `link.start`, `waiting` (no cache: the holiday file is used
//! until kunlun-quote answers), `link.up`, `link.down`, `request.refused`, `invalid`,
//! `cache.write.failed`, `link.stopped`; the queue logs `loaded`, `applied` and
//! `version.regressed`.

use std::sync::Arc;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use kunlun_common::market::trading_calendar::cache::{CalendarCache, CalendarOrigin};
use kunlun_common::market::trading_calendar::CalendarSnapshot;
use kunlun_common::quote::client::{DesiredSet, SubscriptionClient, SubscriptionEvent, SubscriptionSettings};
use kunlun_common::quote::sub::{MarketEvent, FEATURE_CALENDAR};
use kunlun_common::uds_mux_protocol::SHARD_ID_NONE;

use crate::config::{AccountConfig, ROLE_LABEL};
use crate::metrics::Metrics;
use crate::queue::OffHoursQueue;

/// Capacity of the client's event channel: calendars and link changes only.
const EVENT_CAPACITY: usize = 64;

/// Start K30: the subscription client (channel `account_quote` to `[calendar] quote_addr`) with
/// an empty desired set and the `calendar` feature, and the task that applies every calendar to
/// `queue` and stores it in `cache`. Returns the tasks (abort them on shutdown). Must run inside
/// a Tokio runtime.
pub fn start(
    cfg: &AccountConfig,
    queue: Arc<OffHoursQueue>,
    cache: CalendarCache,
    metrics: Arc<Metrics>,
) -> Vec<JoinHandle<()>> {
    let c = &cfg.calendar;
    let settings = SubscriptionSettings {
        subscriber: c.subscriber.clone(),
        addr: c.quote_addr.clone(),
        resync_ms: c.resync_ms,
        request_timeout_ms: c.request_timeout_ms,
        event_capacity: EVENT_CAPACITY,
    };
    let channel = cfg.quote_channel().to_runtime(ROLE_LABEL, SHARD_ID_NONE);
    let (client, events, mut tasks) =
        SubscriptionClient::start_with_features(settings, vec![FEATURE_CALENDAR.to_string()], channel);
    // No symbol: a real `sync` of nothing that carries the feature.
    client.set_desired(DesiredSet::new());
    info!(
        "account.calendar: link.start addr=\"{}\" subscriber={} resync.ms={} timeout.ms={} dir=\"{}\"",
        c.quote_addr,
        c.subscriber,
        c.resync_ms,
        c.request_timeout_ms,
        cache.dir().display()
    );
    if queue.calendar().is_none() {
        info!("account.calendar: waiting rsn=\"no cache; the holiday file is used until kunlun-quote answers\" dir=\"{}\"", cache.dir().display());
    }
    Metrics::set(&metrics.calendar_version, queue.calendar_version().unwrap_or(0));
    Metrics::set(&metrics.calendar_link_up, 0);
    let link = Link {
        client,
        queue,
        cache,
        metrics,
        up: false,
        refused: None,
    };
    tasks.push(tokio::spawn(link.run(events)));
    tasks
}

struct Link {
    /// Kept so the client's driver runs as long as the link.
    client: SubscriptionClient,
    queue: Arc<OffHoursQueue>,
    cache: CalendarCache,
    metrics: Arc<Metrics>,
    /// Whether kunlun-quote answers with the subscription accepted.
    up: bool,
    /// Code of the refusal reported last, until the next answer.
    refused: Option<u32>,
}

impl Link {
    async fn run(mut self, mut events: mpsc::Receiver<SubscriptionEvent>) {
        while let Some(ev) = events.recv().await {
            self.on_event(ev);
        }
        info!("account.calendar: link.stopped subscriber={}", self.client.subscriber());
    }

    fn on_event(&mut self, ev: SubscriptionEvent) {
        match ev {
            SubscriptionEvent::Ack(_) => {
                self.refused = None;
                self.set_up(true, "");
            }
            SubscriptionEvent::Events(events) => {
                for ev in events {
                    match ev {
                        MarketEvent::Calendar { calendar } => self.apply(&calendar),
                        other => debug!("account.calendar: event.ignored event={other:?}"),
                    }
                }
            }
            // An answer follows a link coming up; it decides.
            SubscriptionEvent::Link { up: true, .. } => {}
            SubscriptionEvent::Link { up: false, reason } => self.set_up(false, &reason),
            SubscriptionEvent::Refused(f) => {
                if self.refused != Some(f.code) {
                    warn!(
                        "account.calendar: request.refused subscriber={} code={} text=\"{}\" rsn=\"the calendar in use stays\" hint=\"kunlun-quote's [registry.subscribers.{}] must allow this subscriber\"",
                        self.client.subscriber(),
                        f.code,
                        f.text.replace('"', "'"),
                        self.client.subscriber()
                    );
                    self.refused = Some(f.code);
                }
                self.set_up(false, "refused");
            }
        }
    }

    fn set_up(&mut self, up: bool, reason: &str) {
        if self.up == up {
            return;
        }
        self.up = up;
        self.queue.set_calendar_link(up);
        Metrics::set(&self.metrics.calendar_link_up, u64::from(up));
        let (version, origin) = self
            .queue
            .calendar()
            .map_or((None, CalendarOrigin::File), |c| (Some(c.snapshot.version), c.origin));
        let version = version.map_or_else(|| "-".to_string(), |v| v.to_string());
        if up {
            info!(
                "account.calendar: link.up subscriber={} version={version} origin={origin}",
                self.client.subscriber()
            );
        } else {
            warn!(
                "account.calendar: link.down subscriber={} rsn=\"{}\" version={version} origin={origin} hint=\"the calendar in use stays until kunlun-quote answers again\"",
                self.client.subscriber(),
                reason.replace('"', "'")
            );
        }
    }

    /// Check `snapshot`, apply it to the queue, and cache it.
    fn apply(&mut self, snapshot: &CalendarSnapshot) {
        if let Err(e) = snapshot.validate() {
            warn!(
                "account.calendar: invalid version={} err=\"{}\" rsn=\"the calendar in use is kept\"",
                snapshot.version,
                e.replace('"', "'")
            );
            return;
        }
        self.queue.apply_calendar(snapshot, CalendarOrigin::Quote);
        Metrics::set(&self.metrics.calendar_version, snapshot.version);
        if let Err(e) = self.cache.store(snapshot) {
            warn!(
                "account.calendar: cache.write.failed dir=\"{}\" err=\"{e}\" rsn=\"a restart uses the previous cache or the holiday file until kunlun-quote answers\"",
                self.cache.dir().display()
            );
        }
    }
}
