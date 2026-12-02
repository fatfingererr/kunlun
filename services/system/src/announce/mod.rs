//! System announcements (`[announcements] enabled`): created and ended only on this host through
//! the loopback administration interface (`kunlun-system announce …`, [`http`]), kept in a local
//! journal ([`journal`]), pushed to kunlun-dispatch over the system listener (K25) and to the
//! manager-app sessions as `announcement` events.
//!
//! | Part | Role |
//! |---|---|
//! | [`book`] | Every announcement and its state; the set, the instant ones due, rates, idempotency |
//! | [`journal`] | `create`, `end`, `restart_end` lines with a CRC, synced before anything is pushed or answered |
//! | [`subscribers`] | kunlun-dispatch subscriptions, pushes and acknowledgments |
//! | [`http`] | `/admin/announcements*` |
//! | [`Announcements::publish`] | Every 200 ms (and right after a creation or an end): a changed set goes out with the next `set_rev`; instant announcements due go out with the next `flash_seq`; manager events for what opened or ended; a set not acknowledged within the repush interval goes again, at most three more times |
//!
//! At start the journal is read (a torn last line is cut off); announcements ended or over for
//! more than `keep_days` are compacted away; every live announcement with `until_restart` is ended
//! (`restart_end`, one `rev` higher, a tombstone while its window lasts). A damaged line before the
//! last one makes announcements unavailable until an operator moves the journal away: requests
//! answer E9204 (reason `journal`) and subscriptions are refused.
//!
//! `boot` is a random u64 drawn at every start; `set_rev` and `flash_seq` count from 1 within it.

// `ManagerError` is the error JSON of the answers (about 180 bytes). It is built only when a request
// fails and is moved into the answer, so functions return it by value.
#![allow(clippy::result_large_err)]

pub mod book;
pub mod http;
pub mod journal;
pub mod subscribers;

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use chrono_tz::Tz;
use kunlun_common::announce::catalog::{check_params, render};
use kunlun_common::announce::{
    boot_text, check_texts, host_operator, lookup, AnnounceAck, AnnouncePush, AnnounceSubscribe,
    AnnounceSubscribeAnswer, AnnouncementDetail, AnnouncementResult, AnnouncementView, AnnouncementWire, Audience,
    Delivery, ItemState, Refusal, Schedule, ScheduleRequest, Severity, State, Texts, ANNOUNCEMENT_CATALOG,
};
use kunlun_common::manager::event::AnnouncementEvent;
use kunlun_common::manager::ops::{AnnouncementList, AnnouncementPage};
use kunlun_common::manager::ManagerError;
use kunlun_common::redundant_tcp_server::SessionPushHandle;
use kunlun_common::uds_mux_protocol::ChannelId;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

use crate::config::SystemConfig;
use crate::tasks::Clock;
use book::{Book, EndMark, Record};
use journal::{CreateLine, EndLine, Journal, Line, RestartEndLine, Spec, SyncHook, LINE_VERSION};
use subscribers::{Subscribers, Target};

/// Interval of the scheduler.
pub const TICK: Duration = Duration::from_millis(200);
/// Most characters of the reason of an end.
pub const MAX_END_REASON_CHARS: usize = 256;
/// Service name kunlun-dispatch subscribes with.
pub const DISPATCH_SERVICE: &str = "kunlun-dispatch";

/// The settings of `[announcements]`.
#[derive(Debug, Clone)]
pub struct Settings {
    /// The journal.
    pub journal: PathBuf,
    /// Time zone of the rules (`[directory] timezone`).
    pub tz: Tz,
    /// Most scheduled and active announcements.
    pub max_active: usize,
    /// Most creations per hour.
    pub max_per_hour: usize,
    /// Most instant creations per second.
    pub max_flash_per_sec: usize,
    /// Days an ended or expired announcement is kept.
    pub keep_days: u32,
    /// Most characters of a text.
    pub max_text_chars: usize,
    /// Most lines of a text.
    pub max_text_lines: usize,
    /// Audience when a request names none.
    pub default_audience: Audience,
    /// Longest wait of a request for the acknowledgments, and the repush interval.
    pub ack_wait: Duration,
}

impl Settings {
    /// The settings of `cfg`.
    pub fn from_config(cfg: &SystemConfig) -> Result<Self, String> {
        let a = &cfg.announcements;
        let tz = cfg.directory.timezone.parse::<Tz>().map_err(|_| {
            format!(
                "[directory] timezone {:?} is not an IANA time zone ([announcements] uses it)",
                cfg.directory.timezone
            )
        })?;
        Ok(Self {
            journal: cfg.announcements_journal(),
            tz,
            max_active: a.max_active,
            max_per_hour: a.max_per_hour,
            max_flash_per_sec: a.max_flash_per_sec,
            keep_days: a.keep_days,
            max_text_chars: a.max_text_chars,
            max_text_lines: a.max_text_lines,
            default_audience: a.default_audience,
            ack_wait: Duration::from_millis(a.ack_wait_ms),
        })
    }

    fn repush_interval(&self) -> Duration {
        self.ack_wait.max(Duration::from_millis(200))
    }
}

/// The `code` of a request: a slug, a number or a code text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CodeRef {
    /// `1001`.
    Number(u16),
    /// `maintenance_upgrade`, `1001` or `A1001`.
    Text(String),
}

impl CodeRef {
    fn text(&self) -> String {
        match self {
            CodeRef::Number(n) => n.to_string(),
            CodeRef::Text(t) => t.clone(),
        }
    }
}

/// `POST /admin/announcements`. Unknown members are ignored, so a newer `kunlun-system announce`
/// may send members this version does not know.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateBody {
    /// The code.
    pub code: CodeRef,
    /// Parameters of the code.
    #[serde(default)]
    pub params: BTreeMap<String, String>,
    /// Texts in place of the code's, per language (`custom` needs one).
    #[serde(default)]
    pub texts: Texts,
    /// `info`, `warning`, `critical`; absent for the code's.
    #[serde(default)]
    pub severity: Option<String>,
    /// `clients`, `managers`, `all`; absent for `[announcements] default_audience`.
    #[serde(default)]
    pub audience: Option<String>,
    /// The time rule.
    pub schedule: ScheduleRequest,
    /// End at the next start of kunlun-system.
    #[serde(default)]
    pub until_restart: bool,
    /// Who, recorded as `host:<operator>`.
    #[serde(default)]
    pub operator: String,
    /// Idempotency key; absent for a new one.
    #[serde(default)]
    pub request_id: Option<String>,
    /// Longest wait for the acknowledgments (at most `ack_wait_ms`); absent for `ack_wait_ms`.
    #[serde(default)]
    pub wait_ms: Option<u64>,
}

/// `POST /admin/announcements/{id}/end`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndBody {
    /// Why.
    #[serde(default)]
    pub reason: Option<String>,
    /// Who.
    #[serde(default)]
    pub operator: String,
    /// Idempotency key.
    #[serde(default)]
    pub request_id: Option<String>,
    /// Longest wait for the acknowledgments.
    #[serde(default)]
    pub wait_ms: Option<u64>,
}

/// Pushes the `announcement` event to the manager-app sessions; returns how many it was queued
/// for.
pub type ManagerSink = Arc<dyn Fn(AnnouncementEvent) -> u64 + Send + Sync>;

#[derive(Default)]
struct Counters {
    created: AtomicU64,
    ended: AtomicU64,
    restart_ended: AtomicU64,
    replayed: AtomicU64,
    refused: AtomicU64,
    failed: AtomicU64,
    set_sent: AtomicU64,
    set_failed: AtomicU64,
    set_repushed: AtomicU64,
    set_acked: AtomicU64,
    flash_sent: AtomicU64,
    flash_failed: AtomicU64,
    flash_acked: AtomicU64,
}

fn inc(c: &AtomicU64) {
    c.fetch_add(1, Ordering::Relaxed);
}

/// The last instant push of an announcement.
#[derive(Debug, Clone)]
struct FlashPush {
    seq: u64,
    at: Instant,
    targets: Vec<ChannelId>,
}

/// What has been pushed.
struct Published {
    set_rev: u64,
    flash_seq: u64,
    set: Vec<AnnouncementWire>,
    payload: Arc<Vec<u8>>,
    pushed_at: Instant,
    last_us: i64,
    manager_keys: HashMap<(u64, Option<String>), (u32, ItemState)>,
    flash_of: HashMap<u64, FlashPush>,
    managers_of: HashMap<u64, u64>,
}

struct Inner {
    settings: Settings,
    boot: String,
    clock: Clock,
    broken: Option<String>,
    book: Mutex<Book>,
    journal: Mutex<Option<Journal>>,
    subs: Subscribers,
    published: tokio::sync::Mutex<Published>,
    managers: Mutex<Option<ManagerSink>>,
    counters: Counters,
    wake: Notify,
}

/// The announcements of this kunlun-system.
#[derive(Clone)]
pub struct Announcements {
    inner: Arc<Inner>,
}

/// The running scheduler.
pub struct AnnouncementsTask {
    stop: CancellationToken,
    handle: JoinHandle<()>,
}

impl AnnouncementsTask {
    /// Stops the scheduler.
    pub async fn stop(self) {
        self.stop.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(2), self.handle).await;
    }
}

/// E4005 of a refusal.
pub fn refused(r: Refusal) -> ManagerError {
    ManagerError::from_code(4005, r.message).with_reason(r.reason)
}

/// E9204 of the journal (reason `journal`).
pub fn journal_error(msg: impl Into<String>) -> ManagerError {
    ManagerError::from_code(9204, msg).with_reason("journal")
}

fn set_fingerprint(items: &[AnnouncementWire]) -> Vec<(u64, Option<String>, u32, ItemState)> {
    items.iter().map(|w| (w.id, w.occ.clone(), w.rev, w.state)).collect()
}

fn event_of(w: &AnnouncementWire, audience: Audience) -> AnnouncementEvent {
    AnnouncementEvent {
        id: w.id,
        rev: w.rev,
        occ: w.occ.clone(),
        state: w.state,
        flash: w.flash,
        code: w.code,
        slug: w.slug.clone(),
        cat: w.cat,
        sev: w.sev,
        audience,
        start_ms: w.start_ms,
        end_ms: w.end_ms,
        texts: w.texts.clone(),
    }
}

fn set_payload(boot: &str, set_rev: u64, now_us: i64, items: &[AnnouncementWire]) -> Vec<u8> {
    let push: AnnouncePush = AnnouncePush::Set {
        boot: boot.to_string(),
        set_rev,
        now_ms: now_us.div_euclid(1_000),
        items: items.to_vec(),
    };
    push.payload().unwrap_or_default()
}

fn first_start(s: &Schedule, tz: Tz, now: i64) -> i64 {
    s.shown_window(tz, now).map_or(now, |w| w.start_us)
}

impl Announcements {
    /// Reads the journal, compacts it, ends the `until_restart` announcements and builds the
    /// first set. A journal that cannot be used leaves the announcements unavailable (logged as
    /// an error), never the service.
    pub fn open(settings: Settings, clock: Clock, before_sync: Option<SyncHook>) -> Self {
        let now = clock();
        let boot = boot_text(rand::random::<u64>().max(1));
        let mut book = Book::new(settings.tz);
        let mut broken = None;
        let mut journal = None;
        let counters = Counters::default();
        match Journal::open(&settings.journal, before_sync) {
            Err(e) => {
                error!("system.announce: journal.unusable err=\"{e}\" hint=\"move the journal away and restart kunlun-system\"");
                broken = Some(e.to_string());
            }
            Ok((mut j, lines, _dropped)) => {
                let mut bad = None;
                for (i, line) in lines.iter().enumerate() {
                    if let Err(why) = book.apply(line, false) {
                        bad = Some(format!(
                            "announcement journal {}: line {} is corrupt: {why}",
                            settings.journal.display(),
                            i + 1
                        ));
                        break;
                    }
                }
                if let Some(b) = bad {
                    error!("system.announce: journal.corrupt err=\"{b}\" hint=\"move the journal away and restart kunlun-system\"");
                    broken = Some(b);
                } else {
                    let drop = book.compactable(now, settings.keep_days);
                    if !drop.is_empty() {
                        match j.rewrite(&journal::without(&lines, &drop)) {
                            Ok(()) => {
                                book.forget(&drop);
                                info!(
                                    "system.announce: journal.compacted removed={} kept={}",
                                    drop.len(),
                                    book.records().count()
                                );
                            }
                            Err(e) => warn!("system.announce: journal.compact.failed err=\"{e}\""),
                        }
                    }
                    let ids = book.restart_candidates(now);
                    if !ids.is_empty() {
                        let line = Line::RestartEnd(RestartEndLine {
                            v: LINE_VERSION,
                            ids: ids.clone(),
                            ts_us: now,
                        });
                        match j.append(&line) {
                            Ok(()) => {
                                let _ = book.apply(&line, false);
                                counters.restart_ended.fetch_add(ids.len() as u64, Ordering::Relaxed);
                                warn!("system.announce: restart_end ids={ids:?}");
                            }
                            Err(e) => {
                                error!("system.announce: journal.write.failed err=\"{e}\"");
                                broken = Some(format!(
                                    "announcement journal {}: cannot be written: {e}",
                                    settings.journal.display()
                                ));
                            }
                        }
                    }
                    journal = Some(j);
                }
            }
        }
        let items = book.set_items(now, Audience::includes_clients);
        let payload = Arc::new(set_payload(&boot, 1, now, &items));
        info!(
            "system.announce: open journal=\"{}\" boot={boot} announcements={} live={} set={} state={}",
            settings.journal.display(),
            book.records().count(),
            book.live_count(now),
            items.len(),
            if broken.is_some() { "journal_corrupt" } else { "ok" }
        );
        let published = Published {
            set_rev: 1,
            flash_seq: 0,
            set: items,
            payload,
            pushed_at: Instant::now(),
            last_us: now,
            manager_keys: HashMap::new(),
            flash_of: HashMap::new(),
            managers_of: HashMap::new(),
        };
        Self {
            inner: Arc::new(Inner {
                settings,
                boot,
                clock,
                broken,
                book: Mutex::new(book),
                journal: Mutex::new(journal),
                subs: Subscribers::default(),
                published: tokio::sync::Mutex::new(published),
                managers: Mutex::new(None),
                counters,
                wake: Notify::new(),
            }),
        }
    }

    fn book(&self) -> MutexGuard<'_, Book> {
        self.inner.book.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn now(&self) -> i64 {
        (self.inner.clock)()
    }

    /// The settings.
    pub fn settings(&self) -> &Settings {
        &self.inner.settings
    }

    /// `boot` of this start.
    pub fn boot(&self) -> &str {
        &self.inner.boot
    }

    /// Why announcements are unavailable (a journal that cannot be used).
    pub fn broken(&self) -> Option<&str> {
        self.inner.broken.as_deref()
    }

    /// The subscribers.
    pub fn subscribers(&self) -> &Subscribers {
        &self.inner.subs
    }

    /// Sends the `announcement` events to the manager-app sessions from now on.
    pub fn attach_managers(&self, sink: ManagerSink) {
        *self.inner.managers.lock().unwrap_or_else(|p| p.into_inner()) = Some(sink);
    }

    fn to_managers(&self, event: AnnouncementEvent) -> u64 {
        let sink = self.inner.managers.lock().unwrap_or_else(|p| p.into_inner()).clone();
        sink.map_or(0, |s| s(event))
    }

    /// Starts the scheduler.
    pub fn spawn(&self) -> AnnouncementsTask {
        let stop = CancellationToken::new();
        let me = self.clone();
        let token = stop.clone();
        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = token.cancelled() => break,
                    _ = tokio::time::sleep(TICK) => {}
                    _ = me.inner.wake.notified() => {}
                }
                me.publish().await;
            }
        });
        AnnouncementsTask { stop, handle }
    }

    async fn push_set(&self, payload: &[u8], set_rev: u64, targets: Vec<Target>) {
        let c = &self.inner.counters;
        for t in targets {
            match t.push.push(payload).await {
                Ok(()) => {
                    self.inner
                        .subs
                        .mark_pushed(&t.channel_id, set_rev, t.attempt, Instant::now());
                    if t.attempt > 1 {
                        inc(&c.set_repushed);
                        info!(
                            "system.announce: repush svc={} set_rev={set_rev} attempt={}",
                            t.service, t.attempt
                        );
                    } else {
                        inc(&c.set_sent);
                        debug!(
                            "system.announce: push kind=set svc={} set_rev={set_rev} bytes={}",
                            t.service,
                            payload.len()
                        );
                    }
                }
                Err(e) => {
                    inc(&c.set_failed);
                    warn!(
                        "system.announce: push.failed kind=set svc={} set_rev={set_rev} err=\"{e}\"",
                        t.service
                    );
                    self.inner.subs.remove(&t.channel_id);
                }
            }
        }
    }

    /// One pass of the scheduler at the clock's time: a changed set, instant announcements due,
    /// manager events, repushes.
    pub async fn publish(&self) {
        if self.inner.broken.is_some() {
            return;
        }
        let mut st = self.inner.published.lock().await;
        let now = self.now();
        let (clients, managers, flashes) = {
            let mut book = self.book();
            let clients = book.set_items(now, Audience::includes_clients);
            let managers = book.set_items(now, Audience::includes_managers);
            let flashes = book.take_due_flashes(st.last_us, now);
            (clients, managers, flashes)
        };
        st.last_us = st.last_us.max(now);
        if set_fingerprint(&clients) != set_fingerprint(&st.set) {
            for w in clients.iter().filter(|w| {
                !st.set
                    .iter()
                    .any(|o| o.key() == w.key() && o.rev == w.rev && o.state == w.state)
            }) {
                match w.state {
                    ItemState::Active => info!(
                        "system.announce: window.open id={} occ={} rev={}",
                        w.id,
                        w.occ.as_deref().unwrap_or("-"),
                        w.rev
                    ),
                    ItemState::Ended => info!(
                        "system.announce: tombstone id={} occ={} rev={}",
                        w.id,
                        w.occ.as_deref().unwrap_or("-"),
                        w.rev
                    ),
                }
            }
            for o in st.set.iter().filter(|o| !clients.iter().any(|w| w.key() == o.key())) {
                match o.state {
                    ItemState::Active => info!(
                        "system.announce: window.close id={} occ={}",
                        o.id,
                        o.occ.as_deref().unwrap_or("-")
                    ),
                    ItemState::Ended => info!(
                        "system.announce: tombstone.expired id={} occ={}",
                        o.id,
                        o.occ.as_deref().unwrap_or("-")
                    ),
                }
            }
            st.set_rev += 1;
            st.set = clients;
            st.payload = Arc::new(set_payload(&self.inner.boot, st.set_rev, now, &st.set));
            st.pushed_at = Instant::now();
            let payload = st.payload.clone();
            self.push_set(&payload, st.set_rev, self.inner.subs.all()).await;
        }
        for (rec, w) in flashes {
            let item = Book::wire(&rec, &w, ItemState::Active);
            info!(
                "system.announce: flash id={} occ={} audience={}",
                rec.id,
                w.occ.as_deref().unwrap_or("-"),
                rec.spec.audience.as_str()
            );
            if rec.for_clients() {
                st.flash_seq += 1;
                let push: AnnouncePush = AnnouncePush::Flash {
                    boot: self.inner.boot.clone(),
                    flash_seq: st.flash_seq,
                    now_ms: now.div_euclid(1_000),
                    item: item.clone(),
                };
                let payload = push.payload().unwrap_or_default();
                let at = Instant::now();
                let mut targets = Vec::new();
                for t in self.inner.subs.all() {
                    match t.push.push(&payload).await {
                        Ok(()) => {
                            inc(&self.inner.counters.flash_sent);
                            targets.push(t.channel_id);
                        }
                        Err(e) => {
                            inc(&self.inner.counters.flash_failed);
                            warn!(
                                "system.announce: push.failed kind=flash svc={} flash_seq={} err=\"{e}\"",
                                t.service, st.flash_seq
                            );
                            self.inner.subs.remove(&t.channel_id);
                        }
                    }
                }
                if st.flash_of.len() > 1024 {
                    st.flash_of.clear();
                }
                let seq = st.flash_seq;
                st.flash_of.insert(rec.id, FlashPush { seq, at, targets });
            }
            if rec.for_managers() {
                let n = self.to_managers(event_of(&item, rec.spec.audience));
                st.managers_of.insert(rec.id, n);
            }
        }
        let audiences: HashMap<u64, Audience> = {
            let book = self.book();
            managers
                .iter()
                .filter_map(|w| book.get(w.id).map(|r| (w.id, r.spec.audience)))
                .collect()
        };
        let mut keys = HashMap::new();
        for w in &managers {
            let now_key = (w.rev, w.state);
            if st.manager_keys.get(&w.key()) != Some(&now_key) {
                let n = self.to_managers(event_of(w, audiences.get(&w.id).copied().unwrap_or_default()));
                if st.managers_of.len() > 1024 {
                    st.managers_of.clear();
                }
                st.managers_of.insert(w.id, n);
            }
            keys.insert(w.key(), now_key);
        }
        st.manager_keys = keys;
        let due = self
            .inner
            .subs
            .due_repush(st.set_rev, self.inner.settings.repush_interval(), Instant::now());
        if !due.is_empty() {
            let payload = st.payload.clone();
            self.push_set(&payload, st.set_rev, due).await;
        }
    }

    /// A subscription of `channel_id` (`0x03` with `subscribe_announcements`): the answer, and
    /// whether the set should follow ([`Announcements::push_to`]).
    pub async fn subscribe(
        &self,
        channel_id: ChannelId,
        body: &[u8],
        peer: SocketAddr,
        push: Arc<SessionPushHandle>,
    ) -> (Vec<u8>, bool) {
        let refuse = |error: String| {
            let a = AnnounceSubscribeAnswer {
                ok: false,
                error: Some(error),
                boot: None,
                set_rev: None,
            };
            (serde_json::to_vec(&a).unwrap_or_default(), false)
        };
        if let Some(b) = &self.inner.broken {
            return refuse(format!("announcements are unavailable: {b}"));
        }
        let sub: AnnounceSubscribe = match serde_json::from_slice(body) {
            Ok(s) => s,
            Err(e) => return refuse(format!("not an announcement subscription: {e}")),
        };
        self.inner.subs.register(channel_id, &sub.service, peer, push);
        let set_rev = self.inner.published.lock().await.set_rev;
        let a = AnnounceSubscribeAnswer {
            ok: true,
            error: None,
            boot: Some(self.inner.boot.clone()),
            set_rev: Some(set_rev),
        };
        (serde_json::to_vec(&a).unwrap_or_default(), true)
    }

    /// Pushes the current set to `channel_id` (after its subscription was answered).
    pub async fn push_to(&self, channel_id: &ChannelId) {
        let Some(t) = self.inner.subs.one(channel_id) else {
            return;
        };
        let (payload, set_rev) = {
            let st = self.inner.published.lock().await;
            (st.payload.clone(), st.set_rev)
        };
        self.push_set(&payload, set_rev, vec![t]).await;
    }

    /// Moves the push target of `channel_id` to the connection of its newest message.
    pub fn refresh_push(&self, channel_id: &ChannelId, peer: SocketAddr, push: &Arc<SessionPushHandle>) {
        self.inner.subs.refresh_push(channel_id, peer, push);
    }

    /// An acknowledgment body (`0x09` without its first byte) from `channel_id`.
    pub fn on_ack(&self, channel_id: &ChannelId, body: &[u8]) {
        let ack = match AnnounceAck::from_json(body) {
            Ok(a) => a,
            Err(e) => {
                warn!(
                    "system.announce: ack.invalid cid={} err=\"{e}\"",
                    channel_id.short_hex()
                );
                return;
            }
        };
        if !self.inner.subs.on_ack(channel_id, &self.inner.boot, &ack) {
            debug!(
                "system.announce: ack.ignored cid={} boot={}",
                channel_id.short_hex(),
                ack.boot()
            );
            return;
        }
        match &ack {
            AnnounceAck::Set {
                set_rev,
                service,
                sessions,
                new_items,
                ended_items,
                ..
            } => {
                inc(&self.inner.counters.set_acked);
                info!("system.announce: ack kind=set svc={service} set_rev={set_rev} sessions={sessions} new={new_items} ended={ended_items}");
            }
            AnnounceAck::Flash {
                flash_seq,
                service,
                sessions,
                ..
            } => {
                inc(&self.inner.counters.flash_acked);
                info!("system.announce: ack kind=flash svc={service} flash_seq={flash_seq} sessions={sessions}");
            }
        }
    }

    fn check_request_id(&self, rid: Option<String>) -> Result<String, ManagerError> {
        match rid.filter(|r| !r.trim().is_empty()) {
            Some(r) => {
                kunlun_common::manager::check::check_request_id(&r)
                    .map_err(|e| refused(Refusal::new("bad_field", e)))?;
                Ok(r)
            }
            None => Ok(crate::store::ulid::new_ulid()),
        }
    }

    fn not_usable(&self) -> Result<(), ManagerError> {
        match &self.inner.broken {
            Some(b) => Err(journal_error(format!("announcements are unavailable: {b}"))),
            None => Ok(()),
        }
    }

    fn write(&self, line: &Line) -> Result<(), ManagerError> {
        let mut j = self.inner.journal.lock().unwrap_or_else(|p| p.into_inner());
        let Some(j) = j.as_mut() else {
            return Err(journal_error("the announcement journal is not open"));
        };
        j.append(line).map_err(|e| {
            inc(&self.inner.counters.failed);
            error!(
                "system.announce: journal.write.failed path=\"{}\" err=\"{e}\"",
                j.path().display()
            );
            journal_error(format!("the announcement journal cannot be written: {e}"))
        })
    }

    async fn delivery(&self, id: u64, wait: Duration) -> Option<Delivery> {
        let started = Instant::now();
        let (set, flash, managers) = {
            let st = self.inner.published.lock().await;
            (
                st.set.iter().any(|w| w.id == id).then_some((st.set_rev, st.pushed_at)),
                st.flash_of.get(&id).cloned(),
                st.managers_of.get(&id).copied(),
            )
        };
        let boot = self.inner.boot.clone();
        let waited = |since: Instant| u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX);
        if let Some((set_rev, at)) = set {
            let targets: Vec<ChannelId> = self.inner.subs.all().into_iter().map(|t| t.channel_id).collect();
            let dispatch = self.inner.subs.wait_set(&targets, set_rev, at.max(started), wait).await;
            return Some(Delivery {
                boot,
                set_rev: Some(set_rev),
                flash_seq: None,
                dispatch,
                managers: managers.unwrap_or(0),
                waited_ms: waited(started),
            });
        }
        if let Some(f) = flash {
            let dispatch = self
                .inner
                .subs
                .wait_flash(&f.targets, f.seq, f.at.max(started), wait)
                .await;
            return Some(Delivery {
                boot,
                set_rev: None,
                flash_seq: Some(f.seq),
                dispatch,
                managers: managers.unwrap_or(0),
                waited_ms: waited(started),
            });
        }
        managers.map(|m| Delivery {
            boot,
            set_rev: None,
            flash_seq: None,
            dispatch: Vec::new(),
            managers: m,
            waited_ms: 0,
        })
    }

    fn finish(&self, rid: &str, result: AnnouncementResult) -> Value {
        let v = serde_json::to_value(&result).unwrap_or(Value::Null);
        self.book().remember(rid, self.now(), v.clone());
        v
    }

    /// Creates an announcement (`POST /admin/announcements`) from `peer`: the result and whether it
    /// is the original one of a repeated `request_id`.
    pub async fn create(&self, body: CreateBody, peer: IpAddr) -> Result<(Value, bool), ManagerError> {
        self.not_usable()?;
        let s = &self.inner.settings;
        let now = self.now();
        let rid = self.check_request_id(body.request_id.clone())?;
        if let Some(v) = self.book().replay(&rid, now) {
            inc(&self.inner.counters.replayed);
            return Ok((v, true));
        }
        let spec = self.spec_of(&body, now).inspect_err(|e| {
            inc(&self.inner.counters.refused);
            warn!(
                "system.announce: refused op=create code={:?} reason={} err=\"{}\"",
                body.code.text(),
                e.reason,
                e.message
            );
        });
        let spec = spec.map_err(refused)?;
        let operator = host_operator(&body.operator).map_err(refused)?;
        let wait = body.wait_ms.map_or(s.ack_wait, Duration::from_millis).min(s.ack_wait);
        let id = {
            let mut book = self.book();
            if book.live_count(now) >= s.max_active {
                inc(&self.inner.counters.refused);
                return Err(refused(Refusal::new(
                    "too_many_active",
                    format!(
                        "{} announcements are scheduled or active; at most {} are allowed",
                        book.live_count(now),
                        s.max_active
                    ),
                )));
            }
            let (n, wait_us) = book.creates_in_hour(now);
            if n >= s.max_per_hour {
                inc(&self.inner.counters.refused);
                let ms = u64::try_from(wait_us.div_euclid(1_000).max(1)).unwrap_or(1);
                return Err(ManagerError::from_code(
                    6001,
                    format!(
                        "{n} announcements were created in the last hour; at most {} are allowed",
                        s.max_per_hour
                    ),
                )
                .with_reason("rate_limited")
                .with_retry_after_ms(ms));
            }
            if spec.schedule.is_flash() {
                let (n, wait_us) = book.flashes_in_second(now);
                if n >= s.max_flash_per_sec {
                    inc(&self.inner.counters.refused);
                    let ms = u64::try_from(wait_us.div_euclid(1_000).max(1)).unwrap_or(1);
                    return Err(ManagerError::from_code(
                        6001,
                        format!("at most {} instant announcements per second", s.max_flash_per_sec),
                    )
                    .with_reason("rate_limited")
                    .with_retry_after_ms(ms));
                }
            }
            let id = book.next_id();
            let mut c = CreateLine {
                v: LINE_VERSION,
                id,
                rev: 1,
                ts_us: now,
                operator: operator.clone(),
                peer_ip: Some(peer.to_string()),
                request_id: Some(rid.clone()),
                spec,
                reply: Value::Null,
            };
            let preview = book.view(&Book::record_of(&c, true), now);
            c.reply = serde_json::to_value(AnnouncementResult {
                view: preview,
                delivered: None,
            })
            .unwrap_or(Value::Null);
            let line = Line::Create(Box::new(c));
            self.write(&line)?;
            book.apply(&line, true).map_err(|e| ManagerError::from_code(9000, e))?;
            id
        };
        inc(&self.inner.counters.created);
        {
            let book = self.book();
            if let Some(r) = book.get(id) {
                warn!(
                    "system.announce: created id={id} code={} slug={} sev={} audience={} schedule={} until_restart={} operator={operator} peer=\"{peer}\" request_id={rid}",
                    r.spec.code,
                    r.spec.slug,
                    r.spec.severity.as_str(),
                    r.spec.audience.as_str(),
                    serde_json::to_string(&r.spec.schedule).unwrap_or_default(),
                    r.spec.until_restart
                );
            }
        }
        self.publish().await;
        let delivered = self.delivery(id, wait).await;
        let view = {
            let book = self.book();
            book.get(id).map(|r| book.view(r, self.now()))
        };
        let view = view.ok_or_else(|| ManagerError::from_code(9000, format!("announcement {id} is gone")))?;
        Ok((self.finish(&rid, AnnouncementResult { view, delivered }), false))
    }

    fn spec_of(&self, body: &CreateBody, now: i64) -> Result<Spec, Refusal> {
        let s = &self.inner.settings;
        let code = body.code.text();
        let entry = lookup(&code).ok_or_else(|| {
            Refusal::new(
                "unknown_code",
                format!("{code:?} is not an announcement code (kunlun-system announce catalog)"),
            )
        })?;
        check_params(entry, &body.params)?;
        let overrides = body.texts.without_blank();
        check_texts(&overrides, s.max_text_chars, s.max_text_lines, false)?;
        let pick = |v: &Option<String>| {
            v.as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string)
        };
        let severity = match pick(&body.severity) {
            Some(v) => Severity::parse(&v)
                .ok_or_else(|| Refusal::new("bad_field", format!("severity {v:?} is not info, warning or critical")))?,
            None => entry.severity,
        };
        let audience = match pick(&body.audience) {
            Some(v) => Audience::parse(&v)
                .ok_or_else(|| Refusal::new("bad_field", format!("audience {v:?} is not clients, managers or all")))?,
            None => s.default_audience,
        };
        let schedule = body.schedule.resolve(s.tz, now)?;
        let texts = render(entry, &body.params, &overrides, s.tz, first_start(&schedule, s.tz, now))?;
        check_texts(&texts, s.max_text_chars, s.max_text_lines, true)?;
        Ok(Spec {
            code: entry.code,
            slug: entry.slug.to_string(),
            category: entry.category,
            severity,
            audience,
            params: body.params.clone(),
            texts,
            schedule,
            until_restart: body.until_restart,
        })
    }

    /// Ends announcement `id` early (`POST /admin/announcements/{id}/end`).
    pub async fn end(&self, id: u64, body: EndBody, peer: IpAddr) -> Result<(Value, bool), ManagerError> {
        self.not_usable()?;
        let s = &self.inner.settings;
        let now = self.now();
        let rid = self.check_request_id(body.request_id.clone())?;
        if let Some(v) = self.book().replay(&rid, now) {
            inc(&self.inner.counters.replayed);
            return Ok((v, true));
        }
        let reason = body
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .map(str::to_string);
        if let Some(r) = &reason {
            kunlun_common::manager::check::check_text("reason", r, MAX_END_REASON_CHARS, false)
                .map_err(|e| refused(Refusal::new("bad_field", e)))?;
        }
        let operator = host_operator(&body.operator).map_err(refused)?;
        let wait = body.wait_ms.map_or(s.ack_wait, Duration::from_millis).min(s.ack_wait);
        {
            let mut book = self.book();
            let rec: Record = book
                .get(id)
                .cloned()
                .ok_or_else(|| ManagerError::from_code(9002, format!("announcement {id} does not exist")))?;
            match book.state(&rec, now) {
                State::Ended => {
                    return Err(refused(Refusal::new(
                        "already_ended",
                        format!("announcement {id} has already ended"),
                    )))
                }
                State::Expired => {
                    return Err(refused(Refusal::new(
                        "already_ended",
                        format!("announcement {id} is already over"),
                    )))
                }
                State::Scheduled | State::Active => {}
            }
            let mut e = EndLine {
                v: LINE_VERSION,
                id,
                rev: rec.rev + 1,
                ts_us: now,
                operator: operator.clone(),
                peer_ip: Some(peer.to_string()),
                request_id: Some(rid.clone()),
                reason: reason.clone(),
                reply: Value::Null,
            };
            let mut after = rec.clone();
            after.rev = e.rev;
            after.ended = Some(EndMark {
                us: now,
                reason: reason.clone(),
                by: Some(operator.clone()),
            });
            after.flash_pending = false;
            e.reply = serde_json::to_value(AnnouncementResult {
                view: book.view(&after, now),
                delivered: None,
            })
            .unwrap_or(Value::Null);
            let line = Line::End(Box::new(e));
            self.write(&line)?;
            book.apply(&line, true).map_err(|e| ManagerError::from_code(9000, e))?;
        }
        inc(&self.inner.counters.ended);
        warn!(
            "system.announce: ended id={id} reason=\"{}\" operator={operator} peer=\"{peer}\" request_id={rid}",
            reason.as_deref().unwrap_or("")
        );
        self.publish().await;
        let delivered = self.delivery(id, wait).await;
        let view = {
            let book = self.book();
            book.get(id).map(|r| book.view(r, self.now()))
        };
        let view = view.ok_or_else(|| ManagerError::from_code(9000, format!("announcement {id} is gone")))?;
        Ok((self.finish(&rid, AnnouncementResult { view, delivered }), false))
    }

    /// The announcements now: scheduled and active ones, or every one kept with `all`.
    pub fn list(&self, all: bool) -> Result<Vec<AnnouncementView>, ManagerError> {
        self.not_usable()?;
        let now = self.now();
        Ok(self.book().list(now, all))
    }

    /// One announcement with its changes.
    pub fn detail(&self, id: u64) -> Result<AnnouncementDetail, ManagerError> {
        self.not_usable()?;
        let now = self.now();
        self.book()
            .detail(id, now)
            .ok_or_else(|| ManagerError::from_code(9002, format!("announcement {id} does not exist")))
    }

    /// One page of `announcement.list`: newest first, after the cursor's id.
    pub fn page(&self, p: &AnnouncementList) -> Result<AnnouncementPage, ManagerError> {
        self.not_usable()?;
        let now = self.now();
        let state = p.state.unwrap_or_default();
        let before = p.paging.cursor.as_deref().and_then(|c| c.parse::<u64>().ok());
        let limit = p.paging.effective_limit() as usize;
        let book = self.book();
        let mut items = Vec::new();
        let mut has_more = false;
        for rec in book.records().collect::<Vec<_>>().into_iter().rev() {
            if before.is_some_and(|b| rec.id >= b)
                || p.from_us.is_some_and(|f| rec.created_us < f)
                || p.to_us.is_some_and(|t| rec.created_us >= t)
            {
                continue;
            }
            let v = book.view(rec, now);
            if !state.matches(v.state) {
                continue;
            }
            if items.len() == limit {
                has_more = true;
                break;
            }
            items.push(v);
        }
        let next_cursor = if has_more {
            items.last().map(|v: &AnnouncementView| v.id.to_string())
        } else {
            None
        };
        Ok(AnnouncementPage {
            items,
            next_cursor,
            has_more,
        })
    }

    /// The codes (`GET /admin/announcements/catalog`).
    pub fn catalog(&self) -> Value {
        let items: Vec<Value> = ANNOUNCEMENT_CATALOG
            .iter()
            .map(|e| {
                json!({
                    "code": e.code,
                    "code_text": kunlun_common::announce::code_text(e.code),
                    "slug": e.slug,
                    "category": e.category,
                    "severity": e.severity,
                    "params": e.params.iter().map(|(n, k)| json!({ "name": n, "kind": k })).collect::<Vec<_>>(),
                    "texts": { "zh-CN": e.zh_cn, "en": e.en },
                })
            })
            .collect();
        json!({ "items": items, "timezone": self.inner.settings.tz.name() })
    }

    /// The `announcements` section of `/ready`.
    pub async fn status(&self) -> Value {
        let now = self.now();
        let (set_rev, flash_seq, set) = {
            let st = self.inner.published.lock().await;
            (st.set_rev, st.flash_seq, st.set.len())
        };
        let (active, scheduled) = {
            let book = self.book();
            let states: Vec<State> = book.records().map(|r| book.state(r, now)).collect();
            (
                states.iter().filter(|s| **s == State::Active).count(),
                states.iter().filter(|s| **s == State::Scheduled).count(),
            )
        };
        json!({
            "enabled": true,
            "state": if self.inner.broken.is_some() { "journal_corrupt" } else { "ok" },
            "reason": self.inner.broken,
            "journal": self.inner.settings.journal.display().to_string(),
            "boot": self.inner.boot,
            "set_rev": set_rev,
            "flash_seq": flash_seq,
            "set_items": set,
            "active": active,
            "scheduled": scheduled,
            "subscribers": self.inner.subs.views(),
        })
    }

    /// The gauges of `/metrics`.
    pub fn gauges(&self) -> Vec<(String, i64)> {
        let now = self.now();
        let book = self.book();
        let active = book.records().filter(|r| book.state(r, now) == State::Active).count();
        vec![
            (
                "system_announcements_active".into(),
                i64::try_from(active).unwrap_or(i64::MAX),
            ),
            (
                "system_announcement_subscribers".into(),
                i64::try_from(self.inner.subs.count()).unwrap_or(i64::MAX),
            ),
            (
                "system_announcements_available".into(),
                i64::from(self.inner.broken.is_none()),
            ),
        ]
    }

    /// The counters of `/metrics`: `system_announcements_total{result}` and
    /// `system_announcement_pushes_total{kind,result}`.
    pub fn render_metrics(&self) -> String {
        let c = &self.inner.counters;
        let g = |a: &AtomicU64| a.load(Ordering::Relaxed);
        let mut out = String::from("# TYPE system_announcements_total counter\n");
        for (label, v) in [
            ("created", &c.created),
            ("ended", &c.ended),
            ("restart_ended", &c.restart_ended),
            ("replayed", &c.replayed),
            ("refused", &c.refused),
            ("failed", &c.failed),
        ] {
            out.push_str(&format!("system_announcements_total{{result=\"{label}\"}} {}\n", g(v)));
        }
        out.push_str("# TYPE system_announcement_pushes_total counter\n");
        for (kind, result, v) in [
            ("set", "sent", &c.set_sent),
            ("set", "failed", &c.set_failed),
            ("set", "repushed", &c.set_repushed),
            ("set", "acked", &c.set_acked),
            ("flash", "sent", &c.flash_sent),
            ("flash", "failed", &c.flash_failed),
            ("flash", "acked", &c.flash_acked),
        ] {
            out.push_str(&format!(
                "system_announcement_pushes_total{{kind=\"{kind}\",result=\"{result}\"}} {}\n",
                g(v)
            ));
        }
        out
    }
}
