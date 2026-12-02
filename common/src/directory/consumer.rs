//! The consumer side of the directory, shared by kunlun-dispatch (`auth`), kunlun-account
//! (`trading`) and kunlun-position (`funding`).
//!
//! ```text
//! start      last-applied file ─► ApplyView::apply (the service falls back on its own data when there is none)
//! connected  0x03 subscribe_directory {views, applied} ─► kunlun-system pushes the current publication when it differs
//! push 0x06  decode + validate ─► newer generation: apply, write the last-applied file, ack applied
//!                                 same generation and digest: ack applied again (nothing changes)
//!                                 older generation: ack stale
//!                                 invalid, another view, or refused by the service: ack rejected (nothing changes)
//! ```
//!
//! | Rule | Detail |
//! |---|---|
//! | Order | pushes are handled one at a time, in arrival order |
//! | All or nothing | [`ApplyView::apply`] replaces the whole view or refuses it; the previous view stays in use when it refuses |
//! | Last-applied file | the applied push as JSON, written to a temporary file, synced, then renamed over the previous file; read at start so that a restart without kunlun-system still has the newest publication |
//! | Resubscribe | after every new connection to kunlun-system, naming the generation and digest applied |
//! | Acknowledgment | `0x07` without waiting; a lost one is answered again when kunlun-system pushes the same publication again |
//!
//! Log events: `directory.consumer: restored|subscribed|subscribe.failed|applied|repeat|stale|rejected|ack.failed|last_applied.unreadable|last_applied.save.failed`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use super::{
    AckStatus, AppliedView, DirectoryAck, DirectoryPush, DirectoryView, SubscribeAnswer, SubscribeDirectory, TxnResult,
};
use crate::backoff::ExponentialBackoff;
use crate::redundant_channel::ServerPushHandler;
use crate::system_redundant_client::{SystemClient, KIND_PREFIX_DIRECTORY_PUSH};

/// Longest wait between two failed subscriptions.
const MAX_RETRY: Duration = Duration::from_secs(30);

/// What a consumer subscribes to and where it keeps the view.
#[derive(Debug, Clone)]
pub struct ConsumerSettings {
    /// Service name in the subscription and the acknowledgments (`kunlun-dispatch`, …).
    pub service: String,
    /// The view.
    pub view: DirectoryView,
    /// Last-applied file.
    pub last_applied: PathBuf,
    /// Time to wait for the answer to a subscription.
    pub request_timeout: Duration,
    /// First wait after a failed subscription (doubled up to 30 s).
    pub retry_interval: Duration,
}

/// The service's side: puts a validated push of a newer generation into use.
pub trait ApplyView: Send + Sync + 'static {
    /// Replaces the whole view with `push`, or refuses it (the previous view stays in use). The
    /// position service answers the `funding` transfers it handled; the others answer none.
    fn apply(&self, push: &DirectoryPush) -> Result<Vec<TxnResult>, String>;
}

/// Where the view in use came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AppliedSource {
    /// A push of kunlun-system.
    Directory,
    /// The last-applied file read at start.
    LastApplied,
}

/// The consumer's state for status pages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConsumerSnapshot {
    /// The view.
    pub view: DirectoryView,
    /// Generation in use; `None` before any publication.
    pub generation: Option<u64>,
    /// Its digest.
    pub digest: Option<String>,
    /// Its entries.
    pub count: u64,
    /// Its publication time.
    pub published_us: Option<i64>,
    /// When it was applied.
    pub applied_us: Option<i64>,
    /// Where it came from.
    pub source: Option<AppliedSource>,
    /// Pushes refused since start.
    pub rejected: u64,
}

struct Applied {
    generation: u64,
    digest: String,
    count: u64,
    published_us: i64,
    applied_us: i64,
    source: AppliedSource,
    results: Vec<TxnResult>,
}

/// One view of the directory at one consumer.
pub struct ViewConsumer {
    settings: ConsumerSettings,
    sink: Arc<dyn ApplyView>,
    state: Mutex<Option<Applied>>,
    rejected: AtomicU64,
}

impl std::fmt::Debug for ViewConsumer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ViewConsumer")
            .field("settings", &self.settings)
            .field("applied", &self.applied())
            .finish_non_exhaustive()
    }
}

fn now_us() -> i64 {
    chrono::Utc::now().timestamp_micros()
}

impl ViewConsumer {
    /// A consumer of `settings.view` applying through `sink`.
    pub fn new(settings: ConsumerSettings, sink: Arc<dyn ApplyView>) -> Arc<Self> {
        Arc::new(Self {
            settings,
            sink,
            state: Mutex::new(None),
            rejected: AtomicU64::new(0),
        })
    }

    /// The settings.
    pub fn settings(&self) -> &ConsumerSettings {
        &self.settings
    }

    fn lock(&self) -> MutexGuard<'_, Option<Applied>> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Applies the last-applied file, if there is a usable one; returns its generation. An
    /// unreadable file, one of another view, or one the service refuses is logged and skipped.
    pub fn restore(&self) -> Option<u64> {
        let path = &self.settings.last_applied;
        let push = match load_last_applied(path) {
            Ok(Some(p)) => p,
            Ok(None) => {
                return None;
            }
            Err(e) => {
                warn!(
                    "directory.consumer: last_applied.unreadable svc={} path=\"{}\" err=\"{e}\"",
                    self.settings.service,
                    path.display()
                );
                return None;
            }
        };
        let m = &push.manifest;
        if m.view != self.settings.view {
            warn!(
                "directory.consumer: last_applied.unreadable svc={} path=\"{}\" err=\"the file holds view {}\"",
                self.settings.service,
                path.display(),
                m.view.as_str()
            );
            return None;
        }
        match self.sink.apply(&push) {
            Ok(results) => {
                info!(
                    "directory.consumer: restored svc={} view={} gen={} count={} digest={}",
                    self.settings.service,
                    m.view.as_str(),
                    m.generation,
                    m.count,
                    m.digest
                );
                *self.lock() = Some(Applied {
                    generation: m.generation,
                    digest: m.digest.clone(),
                    count: m.count,
                    published_us: m.published_us,
                    applied_us: now_us(),
                    source: AppliedSource::LastApplied,
                    results,
                });
                Some(m.generation)
            }
            Err(e) => {
                warn!(
                    "directory.consumer: last_applied.unreadable svc={} path=\"{}\" err=\"refused: {e}\"",
                    self.settings.service,
                    path.display()
                );
                None
            }
        }
    }

    /// Generation and digest in use.
    pub fn applied(&self) -> Option<AppliedView> {
        self.lock().as_ref().map(|a| AppliedView {
            view: self.settings.view,
            generation: a.generation,
            digest: a.digest.clone(),
        })
    }

    /// The state for status pages.
    pub fn snapshot(&self) -> ConsumerSnapshot {
        let g = self.lock();
        ConsumerSnapshot {
            view: self.settings.view,
            generation: g.as_ref().map(|a| a.generation),
            digest: g.as_ref().map(|a| a.digest.clone()),
            count: g.as_ref().map_or(0, |a| a.count),
            published_us: g.as_ref().map(|a| a.published_us),
            applied_us: g.as_ref().map(|a| a.applied_us),
            source: g.as_ref().map(|a| a.source),
            rejected: self.rejected.load(Ordering::Relaxed),
        }
    }

    /// The subscription naming what is in use.
    pub fn subscription(&self) -> SubscribeDirectory {
        SubscribeDirectory::new(
            self.settings.service.clone(),
            vec![self.settings.view],
            self.applied().into_iter().collect(),
        )
    }

    fn ack(
        &self,
        generation: u64,
        view: DirectoryView,
        status: AckStatus,
        digest: String,
        detail: Option<String>,
        txn_results: Vec<TxnResult>,
    ) -> DirectoryAck {
        DirectoryAck {
            generation,
            view,
            consumer: self.settings.service.clone(),
            status,
            digest,
            detail,
            txn_results,
        }
    }

    fn reject(&self, generation: u64, view: DirectoryView, digest: String, why: String) -> DirectoryAck {
        self.rejected.fetch_add(1, Ordering::Relaxed);
        warn!(
            "directory.consumer: rejected svc={} view={} gen={generation} err=\"{why}\"",
            self.settings.service,
            view.as_str()
        );
        let detail: String = why.chars().take(500).collect();
        self.ack(generation, view, AckStatus::Rejected, digest, Some(detail), Vec::new())
    }

    /// Handles one push payload (`[0x06][JSON]`) and returns its acknowledgment.
    pub fn handle(&self, payload: &[u8]) -> DirectoryAck {
        let own = self.settings.view;
        let push = match DirectoryPush::decode(payload) {
            Ok(p) => p,
            Err(e) => {
                let (generation, view, digest) = loose_manifest(payload);
                return self.reject(generation, view.unwrap_or(own), digest, e.to_string());
            }
        };
        let m = &push.manifest;
        if m.view != own {
            return self.reject(
                m.generation,
                m.view,
                m.digest.clone(),
                format!("view {} is not the view of {}", m.view.as_str(), self.settings.service),
            );
        }
        let mut state = self.lock();
        if let Some(a) = state.as_ref() {
            if m.generation < a.generation {
                info!(
                    "directory.consumer: stale svc={} view={} gen={} applied={}",
                    self.settings.service,
                    own.as_str(),
                    m.generation,
                    a.generation
                );
                return self.ack(
                    m.generation,
                    own,
                    AckStatus::Stale,
                    m.digest.clone(),
                    Some(format!("generation {} is applied", a.generation)),
                    Vec::new(),
                );
            }
            if m.generation == a.generation {
                if m.digest == a.digest {
                    debug!(
                        "directory.consumer: repeat svc={} view={} gen={}",
                        self.settings.service,
                        own.as_str(),
                        m.generation
                    );
                    return self.ack(
                        m.generation,
                        own,
                        AckStatus::Applied,
                        m.digest.clone(),
                        None,
                        a.results.clone(),
                    );
                }
                let why = format!("generation {} is applied with digest {}", a.generation, a.digest);
                drop(state);
                return self.reject(m.generation, own, m.digest.clone(), why);
            }
        }
        match self.sink.apply(&push) {
            Ok(results) => {
                if let Err(e) = save_last_applied(&self.settings.last_applied, &push) {
                    warn!(
                        "directory.consumer: last_applied.save.failed svc={} path=\"{}\" err=\"{e}\"",
                        self.settings.service,
                        self.settings.last_applied.display()
                    );
                }
                info!(
                    "directory.consumer: applied svc={} view={} gen={} reason={:?} count={} digest={} results={}",
                    self.settings.service,
                    own.as_str(),
                    m.generation,
                    m.reason,
                    m.count,
                    m.digest,
                    results.len()
                );
                *state = Some(Applied {
                    generation: m.generation,
                    digest: m.digest.clone(),
                    count: m.count,
                    published_us: m.published_us,
                    applied_us: now_us(),
                    source: AppliedSource::Directory,
                    results: results.clone(),
                });
                self.ack(m.generation, own, AckStatus::Applied, m.digest.clone(), None, results)
            }
            Err(e) => {
                drop(state);
                self.reject(
                    m.generation,
                    own,
                    m.digest.clone(),
                    format!("refused by {}: {e}", self.settings.service),
                )
            }
        }
    }
}

/// Generation, view and digest of a push that does not decode, as far as they can be read.
fn loose_manifest(payload: &[u8]) -> (u64, Option<DirectoryView>, String) {
    let body = match payload.split_first() {
        Some((&KIND_PREFIX_DIRECTORY_PUSH, rest)) => rest,
        _ => payload,
    };
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        return (0, None, String::new());
    };
    let m = &v["manifest"];
    let generation = m["generation"].as_u64().unwrap_or(0);
    let view = serde_json::from_value::<DirectoryView>(m["view"].clone()).ok();
    let digest = m["digest"].as_str().unwrap_or("").to_string();
    (generation, view, digest)
}

/// Reads a last-applied file: `None` when there is none, an error when it cannot be used.
pub fn load_last_applied(path: &Path) -> Result<Option<DirectoryPush>, String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(e) => {
            return Err(e.to_string());
        }
    };
    let push: DirectoryPush = serde_json::from_slice(&bytes).map_err(|e| format!("not a directory push: {e}"))?;
    push.validate()?;
    Ok(Some(push))
}

/// Writes a last-applied file: a temporary file next to it, synced, then renamed over it.
pub fn save_last_applied(path: &Path, push: &DirectoryPush) -> std::io::Result<()> {
    use std::io::Write as _;
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty());
    if let Some(d) = dir {
        std::fs::create_dir_all(d)?;
    }
    let body = serde_json::to_vec(push).map_err(std::io::Error::other)?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&body)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    #[cfg(unix)]
    if let Some(d) = dir {
        // The rename itself is durable once the directory entry is synced.
        if let Ok(f) = std::fs::File::open(d) {
            let _ = f.sync_all();
        }
    }
    Ok(())
}

/// Hands every directory push to the worker, in arrival order.
struct PushQueue(mpsc::UnboundedSender<Vec<u8>>);

impl ServerPushHandler for PushQueue {
    fn handle(&self, _seq: u64, _status: u8, payload: Vec<u8>) {
        let _ = self.0.send(payload);
    }
}

/// Keeps `consumer` subscribed at kunlun-system through `client` (again after every new
/// connection), applies the pushes one at a time and acknowledges each of them.
pub fn spawn(client: Arc<SystemClient>, consumer: Arc<ViewConsumer>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let (tx, rx) = mpsc::unbounded_channel();
        let handler: Arc<dyn ServerPushHandler> = Arc::new(PushQueue(tx));
        tokio::join!(
            subscribe_loop(client.clone(), consumer.clone(), handler),
            push_loop(client, consumer, rx)
        );
    })
}

async fn subscribe_once(
    client: &SystemClient,
    consumer: &ViewConsumer,
    handler: &Arc<dyn ServerPushHandler>,
) -> Result<SubscribeAnswer, String> {
    let body = consumer.subscription().to_json().map_err(|e| e.to_string())?;
    let reply = client
        .subscribe_directory(&body, handler.clone(), consumer.settings.request_timeout)
        .await
        .map_err(|e| e.to_string())?;
    let start = reply.iter().position(|b| *b == b'{').unwrap_or(0);
    let answer: SubscribeAnswer =
        serde_json::from_slice(&reply[start..]).map_err(|e| format!("unreadable answer: {e}"))?;
    if !answer.ok {
        return Err(answer.error.unwrap_or_else(|| "refused".into()));
    }
    Ok(answer)
}

async fn subscribe_loop(client: Arc<SystemClient>, consumer: Arc<ViewConsumer>, handler: Arc<dyn ServerPushHandler>) {
    let s = &consumer.settings;
    let first = s.retry_interval.max(Duration::from_millis(50));
    let mut backoff = ExponentialBackoff::new(first, MAX_RETRY.max(first));
    let mut reconnects = client.subscribe_reconnects();
    loop {
        if !client.is_up().await {
            if reconnects.changed().await.is_err() {
                return;
            }
            continue;
        }
        // This subscription covers the connections seen so far.
        reconnects.borrow_and_update();
        match subscribe_once(&client, &consumer, &handler).await {
            Ok(answer) => {
                backoff.reset_to(first);
                let applied = consumer.applied().map(|a| a.generation);
                info!(
                    "directory.consumer: subscribed svc={} view={} applied={applied:?} current={:?}",
                    s.service,
                    s.view.as_str(),
                    answer.generation
                );
                if reconnects.changed().await.is_err() {
                    return;
                }
            }
            Err(e) => {
                warn!(
                    "directory.consumer: subscribe.failed svc={} view={} err=\"{e}\" retry.ms={}",
                    s.service,
                    s.view.as_str(),
                    backoff.current().as_millis()
                );
                backoff.sleep_and_advance().await;
            }
        }
    }
}

async fn push_loop(client: Arc<SystemClient>, consumer: Arc<ViewConsumer>, mut rx: mpsc::UnboundedReceiver<Vec<u8>>) {
    while let Some(payload) = rx.recv().await {
        let c = consumer.clone();
        // Applying may write the last-applied file and take the service's locks.
        let ack = match tokio::task::spawn_blocking(move || c.handle(&payload)).await {
            Ok(a) => a,
            Err(e) => {
                warn!(
                    "directory.consumer: ack.failed svc={} err=\"apply task failed: {e}\"",
                    consumer.settings.service
                );
                continue;
            }
        };
        let sent = match ack.to_json() {
            Ok(body) => client.send_directory_ack(&body).await.map_err(|e| e.to_string()),
            Err(e) => Err(e.to_string()),
        };
        if let Err(e) = sent {
            warn!(
                "directory.consumer: ack.failed svc={} gen={} err=\"{e}\"",
                consumer.settings.service, ack.generation
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::customer::AccountStatus;
    use crate::directory::{AuthEntry, PublicationHeader, PublishReason, ViewData};

    #[derive(Default)]
    struct Sink {
        applied: Mutex<Vec<u64>>,
        refuse: std::sync::atomic::AtomicBool,
    }

    impl ApplyView for Sink {
        fn apply(&self, push: &DirectoryPush) -> Result<Vec<TxnResult>, String> {
            if self.refuse.load(Ordering::Relaxed) {
                return Err("records do not load".into());
            }
            self.applied.lock().unwrap().push(push.manifest.generation);
            Ok(Vec::new())
        }
    }

    fn push(generation: u64, accounts: &[&str]) -> DirectoryPush {
        let header = PublicationHeader {
            generation,
            published_us: 1_762_300_800_000_000,
            reason: PublishReason::Scheduled,
            base_generation: None,
            ledger_hwm: 0,
            effective_days: BTreeMap::new(),
        };
        let entries = accounts
            .iter()
            .map(|a| AuthEntry {
                full_account: a.parse().unwrap(),
                status: AccountStatus::Active,
                password_hash: None,
                dma: None,
            })
            .collect();
        DirectoryPush::build(header, ViewData::Auth(entries)).unwrap()
    }

    fn consumer(dir: &Path, sink: Arc<Sink>) -> Arc<ViewConsumer> {
        let settings = ConsumerSettings {
            service: "kunlun-dispatch".into(),
            view: DirectoryView::Auth,
            last_applied: dir.join("directory-auth.json"),
            request_timeout: Duration::from_secs(1),
            retry_interval: Duration::from_millis(100),
        };
        ViewConsumer::new(settings, sink)
    }

    #[test]
    fn newer_generations_apply_older_are_stale_repeats_are_applied_again() {
        let dir = tempfile::tempdir().unwrap();
        let sink = Arc::new(Sink::default());
        let c = consumer(dir.path(), sink.clone());
        assert!(c.subscription().applied.is_empty());
        let p9 = push(9, &["B0010000001"]);
        let ack = c.handle(&p9.encode().unwrap());
        assert_eq!(
            (ack.generation, ack.status, ack.view, ack.consumer.as_str()),
            (9, AckStatus::Applied, DirectoryView::Auth, "kunlun-dispatch")
        );
        assert_eq!(ack.digest, p9.manifest.digest);
        assert_eq!(c.applied().unwrap().generation, 9);
        assert_eq!(
            c.subscription().applied,
            vec![AppliedView {
                view: DirectoryView::Auth,
                generation: 9,
                digest: p9.manifest.digest.clone()
            }]
        );
        // The same publication again: applied, not applied twice.
        assert_eq!(c.handle(&p9.encode().unwrap()).status, AckStatus::Applied);
        assert_eq!(*sink.applied.lock().unwrap(), vec![9]);
        // An older one: stale.
        let ack = c.handle(&push(8, &[]).encode().unwrap());
        assert_eq!((ack.generation, ack.status), (8, AckStatus::Stale));
        // The same generation with other entries: rejected.
        let ack = c.handle(&push(9, &["B0010000002"]).encode().unwrap());
        assert_eq!(ack.status, AckStatus::Rejected);
        // A newer one.
        assert_eq!(
            c.handle(&push(10, &["B0010000001", "B0010000002"]).encode().unwrap())
                .status,
            AckStatus::Applied
        );
        let snap = c.snapshot();
        assert_eq!(
            (snap.generation, snap.count, snap.source, snap.rejected),
            (Some(10), 2, Some(AppliedSource::Directory), 1)
        );
        assert_eq!(*sink.applied.lock().unwrap(), vec![9, 10]);
    }

    #[test]
    fn invalid_or_refused_pushes_change_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let sink = Arc::new(Sink::default());
        let c = consumer(dir.path(), sink.clone());
        c.handle(&push(3, &["B0010000001"]).encode().unwrap());
        let file = std::fs::read(dir.path().join("directory-auth.json")).unwrap();
        // A digest that does not match the entries.
        let mut bad = push(4, &["B0010000001"]);
        bad.manifest.digest = "sha256:00".into();
        let ack = c.handle(&bad.encode().unwrap());
        assert_eq!(
            (ack.generation, ack.status, ack.digest.as_str()),
            (4, AckStatus::Rejected, "sha256:00")
        );
        assert!(ack.detail.unwrap().contains("digest"));
        // Not JSON at all.
        let ack = c.handle(b"\x06{");
        assert_eq!((ack.generation, ack.status), (0, AckStatus::Rejected));
        // Another view.
        let trading = DirectoryPush::build(
            PublicationHeader {
                generation: 5,
                published_us: 1,
                reason: PublishReason::Manual,
                base_generation: None,
                ledger_hwm: 0,
                effective_days: BTreeMap::new(),
            },
            ViewData::Trading(vec![]),
        )
        .unwrap();
        let ack = c.handle(&trading.encode().unwrap());
        assert_eq!((ack.view, ack.status), (DirectoryView::Trading, AckStatus::Rejected));
        // The service refuses the records.
        sink.refuse.store(true, Ordering::Relaxed);
        assert_eq!(c.handle(&push(6, &[]).encode().unwrap()).status, AckStatus::Rejected);
        assert_eq!(c.applied().unwrap().generation, 3);
        assert_eq!(
            std::fs::read(dir.path().join("directory-auth.json")).unwrap(),
            file,
            "the last-applied file is unchanged"
        );
        assert_eq!(c.snapshot().rejected, 4);
    }

    #[test]
    fn a_restart_restores_the_last_applied_publication() {
        let dir = tempfile::tempdir().unwrap();
        let first = consumer(dir.path(), Arc::new(Sink::default()));
        assert_eq!(first.restore(), None, "no file yet");
        first.handle(&push(7, &["B0010000001"]).encode().unwrap());
        let sink = Arc::new(Sink::default());
        let again = consumer(dir.path(), sink.clone());
        assert_eq!(again.restore(), Some(7));
        assert_eq!(*sink.applied.lock().unwrap(), vec![7]);
        assert_eq!(again.snapshot().source, Some(AppliedSource::LastApplied));
        assert_eq!(
            again.handle(&push(7, &["B0010000001"]).encode().unwrap()).status,
            AckStatus::Applied,
            "kunlun-system pushing the same publication"
        );
        assert_eq!(*sink.applied.lock().unwrap(), vec![7]);
        // A damaged file is skipped.
        std::fs::write(dir.path().join("directory-auth.json"), b"{\"manifest\":").unwrap();
        assert_eq!(consumer(dir.path(), Arc::new(Sink::default())).restore(), None);
        assert!(load_last_applied(&dir.path().join("directory-auth.json")).is_err());
        assert_eq!(load_last_applied(&dir.path().join("none.json")), Ok(None));
        // No temporary file is left behind.
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["directory-auth.json".to_string()]);
    }
}
