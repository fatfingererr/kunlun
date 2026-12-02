//! The bridge between the window and `kunlun-manager-client`.
//!
//! [`Bridge`] owns at most one [`ManagerClient`] (one signed-in user). The window drives it
//! through the Tauri commands of [`crate::commands`]; everything here is independent of Tauri
//! so it can be tested against the SDK's scripted manager listener.
//!
//! - **Sign-in** takes the username and password only; where to connect comes from the connection
//!   settings ([`crate::connection`]): a direct TCP connection to kunlun-system's manager listener
//!   when a direct address is set, else the gateway over TLS with its backup ports and the CA
//!   certificate. Before anything is sent, a connection error refuses the sign-in, and the CA
//!   candidates are looked for and checked again ([`check_ca`]), so a CA file put in place while
//!   the App runs is used at the next sign-in. The client connects with the retry schedule read
//!   from `.env`, and two forwarders copy its event stream and every change of its retry queue to
//!   the window's [`Sink`] (a Tauri `ipc::Channel`). A queue change carries the snapshot and its
//!   JSON text (`QueueSnapshot::to_json`), which the window keeps in its local storage; the SDK
//!   leaves out the parameters of calls that hold a password or token.
//! - **TLS cooldown**: when the gateway's certificate cannot be verified, sign-in is refused
//!   without connecting until [`BridgeSettings::tls_cooldown`] has passed, and the error carries
//!   the end of that wait (`cooldown_until_ms`) for the window's countdown. Each failed handshake
//!   counts against this computer's address at the gateway, which blocks an address after five
//!   failures within a minute.
//! - **Calls** take an operation name, its parameters and an optional `request_id`. A write
//!   without one gets a new idempotency key here; a write goes through the SDK's retry queue and
//!   the command returns when it is settled, so the window can follow the attempts of its own
//!   `request_id` in the queue meanwhile.
//! - **Re-attach**: a reloaded window attaches a new sink to the running client instead of
//!   signing in again.
//!
//! Passwords pass through once (sign-in, relogin) and are never stored or logged.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kunlun_common::manager::event::StoreModeEvent;
use kunlun_common::manager::{Call, Op, SessionInfo};
use kunlun_manager_client::{
    new_request_id, Answer, ConnState, Endpoint, Error, ManagerClient, ManagerEvent, QueueSnapshot, RetryPolicy,
    TrustAnchor,
};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::task::JoinHandle;

use crate::connection::{check_ca, ports_text, CaInfo, CaProblem, Connection, ConnectionError};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// How long sign-in waits after the gateway's certificate could not be verified: with one
/// sign-in every 20 s, at most four failed handshakes (three sign-ins and one more) fall within a
/// minute, below the five at which the gateway blocks the address.
pub const TLS_COOLDOWN: Duration = Duration::from_secs(20);

/// Error of a command: an SDK error, no signed-in session, or a sign-in refused before it was
/// sent.
///
/// Serializes like the SDK's error (`{"kind", "message", "retriable", "code", "request_id",
/// "error"}`), with these kinds and extra fields for the shell's own cases:
///
/// | Case | `kind` | Extra fields |
/// |---|---|---|
/// | [`AppError::NotLoggedIn`] | `not_logged_in` | — |
/// | [`AppError::Connection`] | `connection_invalid` | `file`, `key` (see [`ConnectionError`]) |
/// | [`AppError::Ca`] | `ca_missing`, `ca_unusable`, `ca_expired` | `tried`; `path` and `reason`; `path` and `not_after` (see [`CaProblem`]) |
/// | [`AppError::TlsCooldown`] | `tls` | `cooldown_until_ms`: end of the wait, milliseconds since 1970 |
#[derive(Debug)]
pub enum AppError {
    /// An SDK error (transport, server answer, retry queue, configuration).
    Sdk(Error),
    /// No session: sign in first.
    NotLoggedIn,
    /// The connection settings cannot be used; nothing was sent.
    Connection(ConnectionError),
    /// The CA certificate cannot be used; nothing was sent.
    Ca(CaProblem),
    /// The gateway's certificate could not be verified (the TLS error of this or an earlier
    /// sign-in); no sign-in is sent before `until_ms`.
    TlsCooldown {
        /// The TLS error.
        error: Error,
        /// End of the wait, milliseconds since 1970-01-01 UTC.
        until_ms: u64,
    },
}

impl AppError {
    /// Short machine name (`kind` of the serialized form).
    pub fn kind(&self) -> &'static str {
        match self {
            AppError::Sdk(e) => e.kind(),
            AppError::NotLoggedIn => "not_logged_in",
            AppError::Connection(_) => "connection_invalid",
            AppError::Ca(p) => p.kind(),
            AppError::TlsCooldown { error, .. } => error.kind(),
        }
    }
}

impl From<Error> for AppError {
    fn from(e: Error) -> Self {
        AppError::Sdk(e)
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AppError::Sdk(e) => e.fmt(f),
            AppError::NotLoggedIn => f.write_str("not signed in"),
            AppError::Connection(e) => write!(f, "the connection settings are not valid: {}", e.message),
            AppError::Ca(p) => p.fmt(f),
            AppError::TlsCooldown { error, .. } => error.fmt(f),
        }
    }
}

impl Serialize for AppError {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let AppError::Sdk(e) = self {
            return e.serialize(serializer);
        }
        let mut s = serializer.serialize_map(None)?;
        s.serialize_entry("kind", self.kind())?;
        s.serialize_entry("message", &self.to_string())?;
        s.serialize_entry("retriable", &false)?;
        s.serialize_entry("code", &None::<u32>)?;
        s.serialize_entry("request_id", &None::<String>)?;
        s.serialize_entry("error", &None::<Value>)?;
        match self {
            AppError::Sdk(_) | AppError::NotLoggedIn => {}
            AppError::Connection(e) => {
                s.serialize_entry("file", &e.file)?;
                s.serialize_entry("key", &e.key)?;
            }
            AppError::Ca(CaProblem::CaMissing { tried }) => s.serialize_entry("tried", tried)?,
            AppError::Ca(CaProblem::CaUnusable { path, reason }) => {
                s.serialize_entry("path", path)?;
                s.serialize_entry("reason", reason)?;
            }
            AppError::Ca(CaProblem::CaExpired { path, not_after }) => {
                s.serialize_entry("path", path)?;
                s.serialize_entry("not_after", not_after)?;
            }
            AppError::TlsCooldown { until_ms, .. } => s.serialize_entry("cooldown_until_ms", until_ms)?,
        }
        s.end()
    }
}

/// What the sign-in form sends; where to connect comes from the connection settings.
#[derive(Clone, Deserialize)]
pub struct LoginArgs {
    /// Username.
    pub username: String,
    /// Password, used for this login only.
    pub password: String,
}

impl fmt::Debug for LoginArgs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginArgs")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// The signed-in session as the window receives it.
#[derive(Debug, Clone, Serialize)]
pub struct LoginView {
    /// The session (user, role, funds, store mode at login).
    pub session: SessionInfo,
    /// The last `store.mode` event, when one arrived.
    pub store_mode: Option<StoreModeEvent>,
    /// Connection state.
    pub conn: ConnState,
    /// The address of the sign-in: the gateway address of the connection settings, also when the
    /// session went through one of its backup ports, or the direct address.
    pub endpoint: String,
    /// The CA certificate the sign-in through the gateway used; `None` for a direct connection.
    pub ca: Option<CaInfo>,
    /// Key under which the window keeps this user's retry queue (`<addr>|<username>`, see
    /// [`queue_key`]): a queue is resent only by the user and to the system that created it.
    pub queue_key: String,
}

/// What goes to the window.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Push {
    /// An event of the client (server events, connection and queue changes).
    Event {
        /// The event, unchanged.
        event: ManagerEvent,
    },
    /// The retry queue after a change.
    Queue {
        /// The queue.
        snapshot: QueueSnapshot,
        /// Its JSON text, to keep between runs.
        json: String,
    },
}

/// Receiver of pushes (the window's channel).
pub trait Sink: Send + Sync + 'static {
    /// Delivers one push; `false` when the receiver is gone.
    fn push(&self, p: Push) -> bool;
}

/// Settings of the bridge.
#[derive(Debug, Clone)]
pub struct BridgeSettings {
    /// Retry schedule of writes (from `.env`).
    pub retry: RetryPolicy,
    /// Where to connect: the gateway with its backup ports and CA candidates, or the direct
    /// address.
    pub connection: Connection,
    /// How long sign-in waits after the gateway's certificate could not be verified
    /// ([`TLS_COOLDOWN`]).
    pub tls_cooldown: Duration,
    /// Sent with the login.
    pub client_version: String,
}

struct Connected {
    id: u64,
    client: ManagerClient,
    username: String,
    endpoint: String,
    ca: Option<CaInfo>,
    queue_key: String,
    tasks: Vec<JoinHandle<()>>,
}

impl Connected {
    fn view(&self) -> Option<LoginView> {
        Some(LoginView {
            session: self.client.session()?,
            store_mode: self.client.store_mode(),
            conn: self.client.state(),
            endpoint: self.endpoint.clone(),
            ca: self.ca.clone(),
            queue_key: self.queue_key.clone(),
        })
    }

    fn stop_forwarding(&mut self) {
        for t in self.tasks.drain(..) {
            t.abort();
        }
    }
}

type SinkSlot = Arc<Mutex<Option<Arc<dyn Sink>>>>;
type ConnSlot = Arc<Mutex<Option<Connected>>>;

/// The window's connection to kunlun-system.
pub struct Bridge {
    settings: BridgeSettings,
    conn: ConnSlot,
    sink: SinkSlot,
    /// Serializes sign-in and sign-out.
    gate: tokio::sync::Mutex<()>,
    next_id: AtomicU64,
    /// End of the wait after the last TLS error of a sign-in (ms since 1970), with that error.
    tls_cooldown: Mutex<Option<(u64, Error)>>,
}

/// Milliseconds since 1970-01-01 UTC.
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn deliver(slot: &SinkSlot, p: Push) {
    let sink = lock(slot).clone();
    if let Some(s) = sink {
        if !s.push(p) {
            tracing::debug!("manager.app: push.undelivered");
        }
    }
}

/// The `request_id` of a call: the caller's, else a new one for a write, else none.
fn request_id_for(op: &str, params: &Value, request_id: Option<String>) -> Option<String> {
    if request_id.is_some() {
        return request_id;
    }
    let params = if params.is_null() { json!({}) } else { params.clone() };
    match serde_json::from_value::<Op>(json!({ "op": op, "params": params })) {
        Ok(o) if o.is_write() => Some(new_request_id()),
        _ => None,
    }
}

/// Key of the retry queue of `username` signed in at `endpoint`: `<addr>|<username>` with the
/// username in lower case and the endpoint's own address, which for the gateway is the primary
/// address whichever of its ports the session reached, so the same system keeps one key.
pub fn queue_key(endpoint: &Endpoint, username: &str) -> String {
    format!("{}|{}", endpoint.addr(), username.trim().to_ascii_lowercase())
}

/// Decodes a call from the window; a broken one fails with the server's error codes (4004
/// unknown operation, 4005 invalid field, 2301 password policy, …) without being sent.
pub fn build_call(op: &str, params: Value, request_id: Option<String>) -> Result<Call, Error> {
    let request_id = request_id_for(op, &params, request_id);
    let text = serde_json::to_vec(&json!({ "op": op, "params": params, "request_id": request_id }))
        .map_err(|e| Error::Protocol(e.to_string()))?;
    Call::decode(&text).map_err(|e| Error::Server(Box::new(e.to_error())))
}

impl Bridge {
    /// A bridge without a session.
    pub fn new(settings: BridgeSettings) -> Self {
        Self {
            settings,
            conn: Arc::new(Mutex::new(None)),
            sink: Arc::new(Mutex::new(None)),
            gate: tokio::sync::Mutex::new(()),
            next_id: AtomicU64::new(1),
            tls_cooldown: Mutex::new(None),
        }
    }

    /// The endpoint of a sign-in, from the connection settings: the direct address when one is
    /// set, else the gateway with its backup ports and the CA certificate found now among the
    /// candidates (returned with it). Fails without sending anything when the settings cannot be
    /// used or the CA certificate is missing, unusable or expired.
    pub fn endpoint(&self) -> Result<(Endpoint, Option<CaInfo>), AppError> {
        let c = &self.settings.connection;
        if let Some(e) = c.error() {
            return Err(AppError::Connection(e.clone()));
        }
        if let Some(addr) = &c.direct_addr {
            return Ok((Endpoint::Direct { addr: addr.clone() }, None));
        }
        let ca = check_ca(&c.ca_candidates, chrono::Utc::now()).map_err(AppError::Ca)?;
        let endpoint = Endpoint::Gateway {
            addr: c.gateway_addr.clone(),
            trust: TrustAnchor::CaPemFile(ca.path.clone()),
            backup_ports: c.backup_ports.clone(),
        };
        Ok((endpoint, Some(ca)))
    }

    /// The wait after the TLS error of an earlier sign-in, while it lasts.
    fn cooling_down(&self) -> Option<AppError> {
        match &*lock(&self.tls_cooldown) {
            Some((until_ms, error)) if now_ms() < *until_ms => Some(AppError::TlsCooldown {
                error: error.clone(),
                until_ms: *until_ms,
            }),
            _ => None,
        }
    }

    /// Signs in (closing any earlier session) and forwards the client's events to `sink`.
    pub async fn login(&self, args: LoginArgs, sink: Arc<dyn Sink>) -> Result<LoginView, AppError> {
        let _gate = self.gate.lock().await;
        let username = args.username.trim().to_string();
        let route = match self.cooling_down() {
            Some(e) => Err(e),
            None => self.endpoint(),
        };
        let (endpoint, ca) = match route {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(
                    "manager.app: login.refused user={username} kind={} err=\"{e}\"",
                    e.kind()
                );
                return Err(e);
            }
        };
        let addr = endpoint.addr().to_string();
        let queue_key = queue_key(&endpoint, &username);
        match (&endpoint, &ca) {
            (Endpoint::Gateway { backup_ports, .. }, Some(ca)) =>
                tracing::info!(
                    "manager.app: login.start user={username} route=gateway addr={addr} backup_ports={} ca=\"{}\" ca.not_after={}",
                    ports_text(backup_ports),
                    ca.path.display(),
                    ca.not_after
                ),
            _ => tracing::info!("manager.app: login.start user={username} route=direct addr={addr}"),
        }
        self.shut().await;
        *lock(&self.sink) = Some(sink);
        let connected = ManagerClient::builder(endpoint, username.clone(), args.password)
            .client_version(self.settings.client_version.clone())
            .retry(self.settings.retry.clone())
            .connect()
            .await;
        let (client, mut events) = match connected {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(
                    "manager.app: login.failed user={username} addr={addr} kind={} code={:?}",
                    e.kind(),
                    e.code()
                );
                if matches!(e, Error::Tls(_)) {
                    let wait = self.settings.tls_cooldown;
                    let until_ms = now_ms().saturating_add(u64::try_from(wait.as_millis()).unwrap_or(u64::MAX));
                    tracing::warn!(
                        "manager.app: login.cooldown ms={} until_ms={until_ms}",
                        wait.as_millis()
                    );
                    *lock(&self.tls_cooldown) = Some((until_ms, e.clone()));
                    return Err(AppError::TlsCooldown { error: e, until_ms });
                }
                return Err(e.into());
            }
        };
        *lock(&self.tls_cooldown) = None;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (slot, conn) = (self.sink.clone(), self.conn.clone());
        let event_task = tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                let closed = matches!(event, ManagerEvent::Closed { .. });
                deliver(&slot, Push::Event { event });
                if closed {
                    let mut c = lock(&conn);
                    if c.as_ref().is_some_and(|c| c.id == id) {
                        tracing::info!("manager.app: session.closed");
                        c.take();
                    }
                    break;
                }
            }
        });
        let mut queue = client.subscribe_queue();
        let slot = self.sink.clone();
        let queue_task = tokio::spawn(async move {
            while queue.changed().await.is_ok() {
                let snapshot = queue.borrow_and_update().clone();
                let json = snapshot.to_json();
                deliver(&slot, Push::Queue { snapshot, json });
            }
        });
        let c = Connected {
            id,
            client,
            username,
            endpoint: addr,
            ca,
            queue_key,
            tasks: vec![event_task, queue_task],
        };
        let view = c.view().ok_or(AppError::Sdk(Error::Disconnected))?;
        tracing::info!(
            "manager.app: login.ok user={} role={:?} session={}",
            view.session.user.username,
            view.session.user.role,
            view.session.session_id
        );
        *lock(&self.conn) = Some(c);
        Ok(view)
    }

    /// Attaches `sink` to the running session (a reloaded window); `None` without a session.
    pub fn attach(&self, sink: Arc<dyn Sink>) -> Option<LoginView> {
        *lock(&self.sink) = Some(sink);
        lock(&self.conn).as_ref().and_then(Connected::view)
    }

    fn client(&self) -> Result<ManagerClient, AppError> {
        lock(&self.conn)
            .as_ref()
            .map(|c| c.client.clone())
            .ok_or(AppError::NotLoggedIn)
    }

    /// Runs one operation; see [`build_call`].
    pub async fn call(&self, op: &str, params: Value, request_id: Option<String>) -> Result<Answer, AppError> {
        let client = self.client()?;
        let call = build_call(op, params, request_id)?;
        Ok(client.request(call).await?)
    }

    /// Logs in again with the password after the resume token was refused.
    pub async fn relogin(&self, password: String) -> Result<SessionInfo, AppError> {
        let (client, username) = {
            let c = lock(&self.conn);
            let c = c.as_ref().ok_or(AppError::NotLoggedIn)?;
            (c.client.clone(), c.username.clone())
        };
        Ok(client.relogin(username, password).await?)
    }

    /// Ends the session at kunlun-system (`session.logout`) and closes the connection.
    pub async fn logout(&self) -> Result<(), AppError> {
        let _gate = self.gate.lock().await;
        if let Ok(client) = self.client() {
            if let Err(e) = client.logout().await {
                tracing::warn!("manager.app: logout.failed kind={} err=\"{e}\"", e.kind());
            }
        }
        self.shut().await;
        Ok(())
    }

    /// Closes the connection without ending the session at kunlun-system.
    pub async fn close(&self) {
        let _gate = self.gate.lock().await;
        self.shut().await;
    }

    async fn shut(&self) {
        let old = lock(&self.conn).take();
        if let Some(mut c) = old {
            c.stop_forwarding();
            c.client.close().await;
            tracing::info!("manager.app: session.closed user={}", c.username);
        }
    }

    /// The retry queue.
    pub fn queue_snapshot(&self) -> Result<QueueSnapshot, AppError> {
        Ok(self.client()?.queue_snapshot())
    }

    /// Puts back a queue the window kept (`QueueSnapshot::to_json` text); returns the number
    /// of entries in it.
    pub fn queue_restore(&self, json: &str) -> Result<usize, AppError> {
        let client = self.client()?;
        let snapshot = QueueSnapshot::from_json(json)?;
        client.restore_queue(&snapshot);
        tracing::info!("manager.app: queue.restored entries={}", snapshot.entries.len());
        Ok(snapshot.entries.len())
    }

    /// Stops retrying a `retrying` entry.
    pub fn queue_stop(&self, request_id: &str) -> Result<(), AppError> {
        Ok(self.client()?.stop_retry(request_id)?)
    }

    /// Removes a `timed_out` entry.
    pub fn queue_discard(&self, request_id: &str) -> Result<(), AppError> {
        Ok(self.client()?.discard(request_id)?)
    }

    /// Sends a `timed_out` entry again with a new `request_id`.
    pub async fn queue_resubmit(&self, request_id: &str) -> Result<Answer, AppError> {
        let client = self.client()?;
        Ok(client.resubmit(request_id).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize;

    use crate::connection::testing::{ca, gateway, server_pem, write_ca};
    use kunlun_common::manager::event::StoreModeEvent;
    use kunlun_common::manager::model::StoreMode;
    use kunlun_common::manager::{EventBody, ManagerErrorCode, StoreUnavailableReason};
    use kunlun_manager_client::testkit::{FakeAnswer, FakeSystem};
    use kunlun_manager_client::{Clock, EntryState, SystemClock};
    use tokio::sync::mpsc;

    const PW: &str = "admin-password-1";
    const WAIT: Duration = Duration::from_secs(10);

    struct TestSink(mpsc::UnboundedSender<Push>);

    impl Sink for TestSink {
        fn push(&self, p: Push) -> bool {
            self.0.send(p).is_ok()
        }
    }

    fn sink() -> (Arc<dyn Sink>, mpsc::UnboundedReceiver<Push>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Arc::new(TestSink(tx)), rx)
    }

    fn bridge(connection: Connection) -> Bridge {
        Bridge::new(BridgeSettings {
            retry: RetryPolicy {
                initial_ms: 20,
                cap_ms: 80,
                max_ms: 60_000,
                queue: 20,
                jitter: 0.0,
            },
            connection,
            tls_cooldown: TLS_COOLDOWN,
            client_version: "kunlun-manager-app/test".into(),
        })
    }

    /// A bridge whose connection settings name `fake` as the direct address.
    fn direct_to(fake: &FakeSystem) -> Bridge {
        bridge(crate::connection::testing::direct(&fake.addr.to_string()))
    }

    fn admin(password: &str) -> LoginArgs {
        LoginArgs {
            username: "admin".into(),
            password: password.into(),
        }
    }

    fn json_of(e: &AppError) -> Value {
        serde_json::to_value(e).unwrap()
    }

    /// A listener that answers every connection with bytes that are not TLS and counts them: a
    /// TLS client fails its handshake inside TLS.
    async fn not_tls() -> (String, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let accepted = Arc::new(AtomicUsize::new(0));
        let count = accepted.clone();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            while let Ok((mut stream, _)) = listener.accept().await {
                count.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let _ = stream
                        .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
                        .await;
                    let mut buf = [0u8; 1024];
                    let _ = tokio::time::timeout(Duration::from_millis(500), stream.read(&mut buf)).await;
                });
            }
        });
        (addr, accepted)
    }

    async fn next(rx: &mut mpsc::UnboundedReceiver<Push>, what: &str, want: impl Fn(&Push) -> bool) -> Push {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let p = tokio::time::timeout_at(deadline, rx.recv())
                .await
                .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
            let p = p.unwrap_or_else(|| panic!("the push stream ended before {what}"));
            if want(&p) {
                return p;
            }
        }
    }

    #[tokio::test]
    async fn sign_in_calls_events_and_the_kept_queue() {
        let fake = FakeSystem::start(PW).await;
        let b = direct_to(&fake);
        let (s, mut rx) = sink();
        let view = b.login(admin(PW), s).await.expect("login");
        assert_eq!(view.session.user.username, "admin");
        assert_eq!(view.queue_key, format!("{}|admin", fake.addr));
        assert_eq!(
            (view.endpoint, view.ca),
            (fake.addr.to_string(), None),
            "a direct connection uses no CA"
        );
        let p = next(&mut rx, "logged_in", |p| {
            matches!(
                p,
                Push::Event {
                    event: ManagerEvent::LoggedIn { .. }
                }
            )
        })
        .await;
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(
            (v["type"].as_str(), v["event"]["kind"].as_str()),
            (Some("event"), Some("logged_in"))
        );

        // A read goes out once, without a request_id.
        fake.on_call(|c| match c.op.as_str() {
            "account.create" if c.seen < 3 => {
                FakeAnswer::store_unavailable(StoreUnavailableReason::DataUnavailable, 10)
            }
            "account.create" => {
                FakeAnswer::ok(json!({"account": {"full_account": "B0010000001"}, "temp_password": "one-time-pw-123"}))
            }
            _ => FakeAnswer::ok(json!({"items": [], "has_more": false})),
        });
        let a = b.call("account.list", json!({"fund": "B001"}), None).await.unwrap();
        assert_eq!((a.request_id, a.attempts), (None, 1));

        // A write is retried with its request_id until it is applied; the window sees the queue.
        let a = b
            .call(
                "account.create",
                json!({"fund_code": "B001", "name": "Client", "markets": []}),
                Some("r-create-1".into()),
            )
            .await
            .unwrap();
        assert_eq!((a.request_id.as_deref(), a.attempts), (Some("r-create-1"), 3));
        assert_eq!(a.result["temp_password"], "one-time-pw-123");
        let p = next(
            &mut rx,
            "a queued entry",
            |p| matches!(p, Push::Queue { snapshot, .. } if !snapshot.entries.is_empty()),
        )
        .await;
        let Push::Queue { snapshot, json } = p else {
            unreachable!()
        };
        assert_eq!(
            (snapshot.entries[0].request_id.as_str(), snapshot.entries[0].state),
            ("r-create-1", EntryState::Retrying)
        );
        assert_eq!(QueueSnapshot::from_json(&json).unwrap(), snapshot);
        assert_eq!(fake.calls_with("r-create-1").len(), 3);

        // A write without a request_id gets one; a broken call is refused before it is sent.
        let a = b
            .call("account.create", json!({"fund_code": "B001", "name": "Other"}), None)
            .await
            .unwrap();
        assert_eq!(a.request_id.as_deref().map(str::len), Some(32));
        let e = b.call("account.explode", json!({}), None).await.unwrap_err();
        assert_eq!(serde_json::to_value(&e).unwrap()["code"], 4004);
        let e = b
            .call(
                "account.create",
                json!({"fund_code": "B001", "name": "x", "password": "short"}),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(
            serde_json::to_value(&e).unwrap()["code"],
            ManagerErrorCode::PasswordPolicy.code()
        );

        // A write with a password is kept without its parameters.
        fake.on_call(|_| FakeAnswer::store_unavailable(StoreUnavailableReason::DataUnavailable, 10_000));
        let b = Arc::new(b);
        let b2 = b.clone();
        let pending = tokio::spawn(async move {
            b2.call(
                "account.reset_password",
                json!({"full_account": "B0010000001", "password": "a-new-password-1"}),
                Some("r-pw".into()),
            )
            .await
        });
        let p = next(
            &mut rx,
            "the password write in the queue",
            |p| matches!(p, Push::Queue { snapshot, .. } if snapshot.entries.iter().any(|e| e.request_id == "r-pw")),
        )
        .await;
        let Push::Queue { json, .. } = p else { unreachable!() };
        assert!(!json.contains("a-new-password-1"), "{json}");
        let kept = QueueSnapshot::from_json(&json).unwrap();
        let entry = kept.entries.iter().find(|e| e.request_id == "r-pw").unwrap();
        assert!(entry.call.is_none() && !entry.resumable);
        b.queue_stop("r-pw").unwrap();
        let stopped = pending.await.unwrap().unwrap_err();
        assert_eq!(serde_json::to_value(&stopped).unwrap()["kind"], "stopped");

        // Server events reach the window.
        fake.push_event(EventBody::StoreMode(StoreModeEvent {
            mode: StoreMode::DataUnavailable,
            since_us: 1,
            reason: Some(StoreUnavailableReason::DataUnavailable),
            data_mode: None,
            data_restarts: 1,
            launcher_gave_up: false,
        }));
        let p = next(&mut rx, "store.mode with a restart", |p| {
            let v = serde_json::to_value(p).unwrap();
            v["event"]["kind"] == "server"
                && v["event"]["event"]["event"] == "store.mode"
                && v["event"]["event"]["data_restarts"] == 1
        })
        .await;
        assert!(matches!(
            p,
            Push::Event {
                event: ManagerEvent::Server { .. }
            }
        ));

        // Sign out: no session afterwards.
        b.logout().await.unwrap();
        let e = b.call("account.list", json!({}), None).await.unwrap_err();
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(
            (v["kind"].as_str(), v["retriable"].as_bool(), v["code"].is_null()),
            (Some("not_logged_in"), Some(false), true)
        );
        assert!(b.queue_snapshot().is_err());
    }

    #[tokio::test]
    async fn announcements_reach_the_window_and_their_list_is_a_read() {
        use kunlun_common::announce::{Audience, Category, ItemState, Severity, Texts};
        use kunlun_common::manager::event::AnnouncementEvent;
        use kunlun_common::manager::ManagerError;

        let fake = FakeSystem::start(PW).await;
        let b = direct_to(&fake);
        let (s, mut rx) = sink();
        b.login(admin(PW), s).await.expect("login");

        // The read of the announcements in force goes out once, without a request_id, with the
        // parameters as the window sent them; the answer comes back as it is.
        fake.on_call(|c| match c.op.as_str() {
            "announcement.list" => FakeAnswer::ok(json!({
                "items": [{"id": 17, "rev": 1, "state": "active", "flash": false, "code": 1001, "slug": "maintenance_upgrade",
                    "category": "maintenance", "severity": "warning", "audience": "all", "params": {"minutes": "5"},
                    "texts": {"zh-CN": "系统维护升级中，预计 5 分钟后恢复。", "en": "back soon"},
                    "schedule": {"kind": "once", "start_us": 1, "end_us": 2}, "window": {"start_us": 1, "end_us": 2, "occ": null},
                    "until_restart": true, "created_us": 1, "created_by": "host:ops"}],
                "next_cursor": null, "has_more": false
            })),
            _ => FakeAnswer::err(ManagerError::from_code(4004, "not here").with_reason("not_available")),
        });
        let a = b
            .call("announcement.list", json!({"state": "current", "limit": 100}), None)
            .await
            .unwrap();
        assert_eq!((a.request_id, a.attempts), (None, 1));
        assert_eq!(
            (
                a.result["items"][0]["id"].as_u64(),
                a.result["items"][0]["texts"]["zh-CN"].as_str()
            ),
            (Some(17), Some("系统维护升级中，预计 5 分钟后恢复。"))
        );
        // The next page of the history carries the cursor; broken parameters are refused unsent.
        b.call(
            "announcement.list",
            json!({"state": "ended", "cursor": "16", "limit": 50}),
            None,
        )
        .await
        .unwrap();
        for bad in [json!({"cursor": "abc"}), json!({"state": "later"}), json!({"limit": 0})] {
            let e = b.call("announcement.list", bad.clone(), None).await.unwrap_err();
            assert_eq!(json_of(&e)["code"], 4005, "{bad}");
        }
        let sent: Vec<Value> = fake
            .log()
            .calls
            .iter()
            .filter(|c| c.op == "announcement.list")
            .map(|c| c.params.clone())
            .collect();
        assert_eq!(
            sent,
            [
                json!({"state": "current", "limit": 100}),
                json!({"state": "ended", "cursor": "16", "limit": 50})
            ]
        );

        // A system service without announcements answers E4004, which the window recognizes.
        let e = b.call("audit.list", json!({}), None).await.unwrap_err();
        assert_eq!(
            (json_of(&e)["code"].as_u64(), json_of(&e)["error"]["reason"].as_str()),
            (Some(4004), Some("not_available"))
        );

        // The event reaches the window with every field it shows, as kunlun-system sent it.
        fake.push_event(EventBody::Announcement(AnnouncementEvent {
            id: 18,
            rev: 2,
            occ: Some("2026-11-18".into()),
            state: ItemState::Ended,
            flash: false,
            code: 1001,
            slug: "maintenance_upgrade".into(),
            cat: Category::Maintenance,
            sev: Severity::Critical,
            audience: Audience::Managers,
            start_ms: Some(1_794_990_000_000),
            end_ms: Some(1_794_990_300_000),
            texts: Texts::new(
                "系统维护升级中，预计 5 分钟后恢复。",
                "System maintenance and upgrade in progress; expected back in about 5 minutes.",
            ),
        }));
        let p = next(&mut rx, "the announcement", |p| {
            serde_json::to_value(p).unwrap()["event"]["event"]["event"] == "announcement"
        })
        .await;
        let mut ev = serde_json::to_value(&p).unwrap()["event"]["event"].clone();
        assert!(ev["seq"].as_u64().is_some() && ev["ts_us"].as_i64().is_some(), "{ev}");
        let fields = ev.as_object_mut().unwrap();
        fields.remove("seq");
        fields.remove("ts_us");
        assert_eq!(
            ev,
            json!({
                "event": "announcement", "id": 18, "rev": 2, "occ": "2026-11-18", "state": "ended", "flash": false,
                "code": 1001, "slug": "maintenance_upgrade", "cat": "maintenance", "sev": "critical", "audience": "managers",
                "start_ms": 1_794_990_000_000_i64, "end_ms": 1_794_990_300_000_i64,
                "texts": {"zh-CN": "系统维护升级中，预计 5 分钟后恢复。", "en": "System maintenance and upgrade in progress; expected back in about 5 minutes."}
            })
        );

        // An event the shell does not know reaches the window under the name of the unknown
        // variant, which the window skips.
        fake.push_event(EventBody::Unknown);
        let p = next(&mut rx, "the unknown event", |p| {
            let v = serde_json::to_value(p).unwrap();
            v["event"]["kind"] == "server" && v["event"]["event"]["event"] != "announcement"
        })
        .await;
        assert_eq!(serde_json::to_value(&p).unwrap()["event"]["event"]["event"], "Unknown");
        b.close().await;
    }

    #[tokio::test]
    async fn a_kept_queue_is_restored_after_sign_in() {
        let fake = FakeSystem::start(PW).await;
        fake.on_call(|c| {
            if c.seen < 2 {
                FakeAnswer::store_unavailable(StoreUnavailableReason::DataStarting, 10)
            } else {
                FakeAnswer::ok(json!({"version": 3}))
            }
        });
        let b = direct_to(&fake);
        let (s, mut rx) = sink();
        b.login(admin(PW), s).await.unwrap();
        let kept = QueueSnapshot {
            version: kunlun_manager_client::QUEUE_SNAPSHOT_VERSION,
            saved_at_ms: 1,
            entries: vec![kunlun_manager_client::QueueEntry {
                request_id: "r-kept".into(),
                op: "account.update".into(),
                target: "B0010000001".into(),
                state: EntryState::Retrying,
                attempt: 2,
                next_at_ms: None,
                reason: Some("data_unavailable".into()),
                created_at_ms: SystemClock.now_ms(),
                deadline_ms: 0,
                last_error: None,
                in_doubt: None,
                stoppable: true,
                resumable: true,
                call: Some(
                    json!({"op": "account.update", "params": {"full_account": "B0010000001", "version": 2, "name": "New"}, "request_id": "r-kept"}),
                ),
            }],
        };
        assert_eq!(b.queue_restore(&kept.to_json()).unwrap(), 1);
        // The restored write resumes with its request_id and leaves the queue once applied.
        next(&mut rx, "the restored entry done", |p| matches!(p, Push::Event { event: ManagerEvent::Queue { change } } if change.entry.request_id == "r-kept" && change.removed)).await;
        assert!(!fake.calls_with("r-kept").is_empty());
        let e = b
            .queue_restore("{\"version\": 9, \"saved_at_ms\": 0, \"entries\": []}")
            .unwrap_err();
        assert_eq!(serde_json::to_value(&e).unwrap()["kind"], "decode");
        b.close().await;
    }

    #[tokio::test]
    async fn sign_in_refusals_and_endpoint_checks() {
        let fake = FakeSystem::start(PW).await;
        let b = direct_to(&fake);
        let (s, _rx) = sink();
        let e = b.login(admin("wrong-password-1"), s.clone()).await.unwrap_err();
        let v = json_of(&e);
        assert_eq!(
            (v["kind"].as_str(), v["code"].as_u64()),
            (Some("login_rejected"), Some(2200))
        );
        assert!(
            v.get("cooldown_until_ms").is_none(),
            "a refused login starts no cooldown"
        );
        assert!(b.attach(s.clone()).is_none());
        assert!(!format!("{:?}", admin(PW)).contains(PW));

        // Connection settings that cannot be used refuse the sign-in before anything is sent.
        let (gw_addr, accepted) = not_tls().await;
        let mut broken = gateway(&gw_addr, Vec::new(), Vec::new());
        broken.errors.push(ConnectionError {
            file: Some("C:\\App\\connection.env".into()),
            key: Some("KUNLUN_TLS_CA".into()),
            message: "KUNLUN_TLS_CA=\";\" names no CA certificate file".into(),
        });
        let e = bridge(broken).login(admin(PW), s.clone()).await.unwrap_err();
        let v = json_of(&e);
        assert_eq!(
            (v["kind"].as_str(), v["key"].as_str(), v["file"].as_str()),
            (
                Some("connection_invalid"),
                Some("KUNLUN_TLS_CA"),
                Some("C:\\App\\connection.env")
            )
        );
        assert_eq!((v["retriable"].as_bool(), v["code"].is_null()), (Some(false), true));

        // CA problems, checked at every sign-in and never sent to the gateway.
        let tmp = tempfile::tempdir().unwrap();
        let (first, second) = (tmp.path().join("certs").join("ca.pem"), tmp.path().join("ca.pem"));
        let b = bridge(gateway(&gw_addr, vec![first.clone(), second.clone()], Vec::new()));
        let e = b.login(admin(PW), s.clone()).await.unwrap_err();
        let v = json_of(&e);
        assert_eq!(v["kind"], "ca_missing");
        assert_eq!(
            v["tried"],
            json!([first.display().to_string(), second.display().to_string()])
        );
        let root = ca(30);
        for (text, kind) in [
            ("-----BEGIN CERTIFICATE-----\n".to_string(), "ca_unusable"),
            (format!("{}{}", root.cert_pem, root.key_pem), "ca_unusable"),
            (server_pem(&root), "ca_unusable"),
        ] {
            std::fs::write(&second, text).unwrap();
            let e = b.login(admin(PW), s.clone()).await.unwrap_err();
            let v = json_of(&e);
            assert_eq!(
                (v["kind"].as_str(), v["path"].as_str()),
                (Some(kind), Some(second.display().to_string().as_str())),
                "{v}"
            );
            assert!(v["reason"].as_str().is_some_and(|r| !r.is_empty()), "{v}");
        }
        assert_eq!(accepted.load(Ordering::SeqCst), 0, "nothing reached the gateway");

        // A CA put in place while the App runs is used at the next sign-in, from the first
        // candidate that exists.
        std::fs::write(&second, &root.cert_pem).unwrap();
        let (endpoint, used) = b.endpoint().unwrap();
        assert_eq!(
            endpoint,
            Endpoint::Gateway {
                addr: gw_addr.clone(),
                trust: TrustAnchor::CaPemFile(second.clone()),
                backup_ports: Vec::new()
            }
        );
        assert_eq!(used.map(|c| c.path), Some(second.clone()));
        write_ca(tmp.path(), "certs/ca.pem");
        assert!(
            matches!(b.endpoint(), Ok((Endpoint::Gateway { trust: TrustAnchor::CaPemFile(p), .. }, _)) if p == first)
        );

        // A reloaded window re-attaches to the running session.
        let b = direct_to(&fake);
        let (s2, _rx2) = sink();
        b.login(admin(PW), s).await.unwrap();
        assert_eq!(b.attach(s2).map(|v| v.session.user.username), Some("admin".to_string()));
        b.close().await;
        assert!(matches!(
            b.call("session.info", Value::Null, None).await,
            Err(AppError::NotLoggedIn)
        ));
    }

    #[tokio::test]
    async fn a_tls_failure_holds_sign_in_back_for_the_cooldown() {
        let (gw_addr, accepted) = not_tls().await;
        let tmp = tempfile::tempdir().unwrap();
        let (ca_file, _) = write_ca(tmp.path(), "ca.pem");
        let mut settings = BridgeSettings {
            retry: RetryPolicy::default(),
            connection: gateway(&gw_addr, vec![ca_file], Vec::new()),
            tls_cooldown: Duration::from_millis(400),
            client_version: "kunlun-manager-app/test".into(),
        };
        let b = Bridge::new(settings.clone());
        let (s, _rx) = sink();
        let before = now_ms();
        let e = b.login(admin(PW), s.clone()).await.unwrap_err();
        let v = json_of(&e);
        assert_eq!(
            (v["kind"].as_str(), v["retriable"].as_bool()),
            (Some("tls"), Some(false)),
            "{v}"
        );
        let until = v["cooldown_until_ms"].as_u64().expect("the end of the wait");
        assert!(until >= before + 400 && until <= now_ms() + 400, "{until}");
        assert_eq!(accepted.load(Ordering::SeqCst), 1);

        // During the wait a sign-in is refused with the same error and deadline, unsent.
        let again = json_of(&b.login(admin(PW), s.clone()).await.unwrap_err());
        assert_eq!(
            (again["kind"].as_str(), again["cooldown_until_ms"].as_u64()),
            (Some("tls"), Some(until))
        );
        assert_eq!(again["message"], v["message"]);
        assert_eq!(accepted.load(Ordering::SeqCst), 1, "nothing was sent during the wait");

        // Afterwards the next sign-in connects again (and fails again here).
        tokio::time::sleep(Duration::from_millis(450)).await;
        let later = json_of(&b.login(admin(PW), s.clone()).await.unwrap_err());
        assert!(
            later["cooldown_until_ms"].as_u64().is_some_and(|t| t > until),
            "{later}"
        );
        assert_eq!(accepted.load(Ordering::SeqCst), 2);

        // A connection that cannot be made at all starts no cooldown.
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_addr = closed.local_addr().unwrap().to_string();
        drop(closed);
        settings.connection.gateway_addr = closed_addr;
        let b = Bridge::new(settings);
        for _ in 0..2 {
            let v = json_of(&b.login(admin(PW), s.clone()).await.unwrap_err());
            assert_eq!(v["kind"], "io", "{v}");
            assert!(v.get("cooldown_until_ms").is_none(), "{v}");
        }
    }

    #[test]
    fn the_gateway_takes_the_backup_ports_of_the_settings_and_the_queue_key_its_primary_address() {
        let tmp = tempfile::tempdir().unwrap();
        let (ca_file, _) = write_ca(tmp.path(), "ca.pem");
        let b = bridge(gateway("gw.example.com:8888", vec![ca_file.clone()], vec![8889, 8890]));
        let (verified, used) = b.endpoint().unwrap();
        assert_eq!(
            verified,
            Endpoint::Gateway {
                addr: "gw.example.com:8888".into(),
                trust: TrustAnchor::CaPemFile(ca_file.clone()),
                backup_ports: vec![8889, 8890]
            }
        );
        assert_eq!(used.as_ref().map(|c| c.subject.as_str()), Some("CN=kunlun test CA"));
        // The direct connection has no backup ports and no CA, whatever the candidates.
        let mut direct = gateway(
            "gw.example.com:8888",
            vec![PathBuf::from("missing.pem")],
            vec![8889, 8890],
        );
        direct.direct_addr = Some("127.0.0.1:7778".into());
        assert_eq!(
            bridge(direct).endpoint().unwrap(),
            (
                Endpoint::Direct {
                    addr: "127.0.0.1:7778".into()
                },
                None
            )
        );
        // Without backup ports in the settings the gateway has none.
        let alone = bridge(gateway("gw.example.com:8888", vec![ca_file], Vec::new()));
        assert!(matches!(alone.endpoint(), Ok((Endpoint::Gateway { backup_ports, .. }, _)) if backup_ports.is_empty()));

        // The queue key names the primary address, whatever the backup ports, so a session on a
        // backup port keeps the queue of the same system.
        assert_eq!(queue_key(&verified, "MGR01"), "gw.example.com:8888|mgr01");
        let alone = Endpoint::Gateway {
            addr: "gw.example.com:8888".into(),
            trust: TrustAnchor::CaPem(Vec::new()),
            backup_ports: Vec::new(),
        };
        assert_eq!(queue_key(&alone, " mgr01 "), queue_key(&verified, "mgr01"));
        assert_eq!(
            queue_key(
                &Endpoint::Direct {
                    addr: "127.0.0.1:7778".into()
                },
                "admin"
            ),
            "127.0.0.1:7778|admin"
        );
    }

    #[test]
    fn the_shell_errors_serialize_like_the_sdk_errors() {
        let ca = json_of(&AppError::Ca(CaProblem::CaExpired {
            path: "C:\\App\\certs\\ca.pem".into(),
            not_after: "2027-01-31T15:59:59Z".into(),
        }));
        assert_eq!(
            ca,
            json!({
                "kind": "ca_expired",
                "message": "the CA certificate in \"C:\\App\\certs\\ca.pem\" expired at 2027-01-31T15:59:59Z",
                "retriable": false,
                "code": null,
                "request_id": null,
                "error": null,
                "path": "C:\\App\\certs\\ca.pem",
                "not_after": "2027-01-31T15:59:59Z",
            })
        );
        let v = json_of(&AppError::NotLoggedIn);
        assert_eq!(
            (
                v["kind"].as_str(),
                v["message"].as_str(),
                v.as_object().map(|o| o.len())
            ),
            (Some("not_logged_in"), Some("not signed in"), Some(6))
        );
        let v = json_of(&AppError::TlsCooldown {
            error: Error::Tls("TLS handshake failed: x".into()),
            until_ms: 42,
        });
        assert_eq!(
            (v["kind"].as_str(), v["cooldown_until_ms"].as_u64()),
            (Some("tls"), Some(42))
        );
        assert_eq!(v["message"], "TLS error: TLS handshake failed: x");
        let v = json_of(&AppError::Sdk(Error::Io(Arc::new(std::io::Error::other("refused")))));
        assert_eq!(
            (v["kind"].as_str(), v.as_object().map(|o| o.len())),
            (Some("io"), Some(6))
        );
    }

    #[test]
    fn calls_are_decoded_with_the_protocol_rules() {
        let c = build_call("account.list", Value::Null, None).unwrap();
        assert_eq!((c.op.name(), c.request_id), ("account.list", None));
        let c = build_call(
            "transfer.cancel",
            json!({"txn_uid": "01JE0000000000000000000000"}),
            None,
        )
        .unwrap();
        assert!(c.request_id.is_some());
        let c = build_call(
            "transfer.cancel",
            json!({"txn_uid": "01JE0000000000000000000000"}),
            Some("r-1".into()),
        )
        .unwrap();
        assert_eq!(c.request_id.as_deref(), Some("r-1"));
        let e = build_call("transfer.cancel", json!({"txn_uid": "x"}), Some("bad id!".into())).unwrap_err();
        assert_eq!(e.code(), Some(4005));
        assert_eq!(build_call("nope", json!({}), None).unwrap_err().code(), Some(4004));
    }

    #[test]
    fn the_fund_board_and_days_are_reads_decoded_with_their_range_rules() {
        let c = build_call(
            "pnl.fund_board",
            json!({"fund": "A001", "market": "cna", "ccy": "CNY"}),
            None,
        )
        .unwrap();
        assert_eq!(
            (c.op.name(), c.op.is_write(), c.request_id),
            ("pnl.fund_board", false, None)
        );
        let c = build_call(
            "pnl.fund_board",
            json!({"fund": "A001", "market": "cna", "ccy": "CNY", "all_symbols": true}),
            None,
        )
        .unwrap();
        assert_eq!(c.op.name(), "pnl.fund_board");
        let c = build_call(
            "pnl.fund_days",
            json!({"fund": "A001", "market": "cna", "ccy": "CNY", "from_day": 20260820, "to_day": 20261125}),
            None,
        )
        .unwrap();
        assert_eq!(
            (c.op.name(), c.op.is_write(), c.request_id),
            ("pnl.fund_days", false, None)
        );
        assert_eq!(
            build_call(
                "pnl.fund_days",
                json!({"fund": "A001", "market": "cna", "ccy": "CNY", "to_day": 20261125}),
                None
            )
            .unwrap()
            .op
            .name(),
            "pnl.fund_days"
        );
        // Refused in the shell, before anything is sent: a range of more than three years, a
        // range that ends before it starts, and an FX range without its currency.
        for params in [
            json!({"fund": "A001", "market": "cna", "from_day": 20231124, "to_day": 20261125}),
            json!({"fund": "A001", "market": "cna", "from_day": 20261126, "to_day": 20261125}),
            json!({"fund": "A001", "market": "fx", "to_day": 20261125}),
        ] {
            assert_eq!(
                build_call("pnl.fund_days", params.clone(), None).unwrap_err().code(),
                Some(4005),
                "{params}"
            );
        }
    }

    #[test]
    fn the_account_days_are_a_read_decoded_with_the_range_rules_of_the_fund_days() {
        // The parameters as the account PnL page sends them.
        let c = build_call("pnl.account_days", json!({"full_account": "A0010000004", "market": "cna", "ccy": "CNY", "from_day": 20260820, "to_day": 20261125}), None).unwrap();
        assert_eq!(
            (c.op.name(), c.op.is_write(), c.request_id),
            ("pnl.account_days", false, None)
        );
        let Op::PnlAccountDays(p) = &c.op else {
            panic!("{:?}", c.op)
        };
        assert_eq!(
            (p.full_account.to_string(), p.from_day, p.to_day),
            ("A0010000004".to_string(), Some(20260820), Some(20261125))
        );
        assert_eq!(
            build_call(
                "pnl.account_days",
                json!({"full_account": "A0010000004", "market": "cna"}),
                None
            )
            .unwrap()
            .op
            .name(),
            "pnl.account_days"
        );
        // Refused in the shell, before anything is sent: a range of more than three years, a
        // reversed range, an FX range without its currency, and a fund code for the account.
        for params in [
            json!({"full_account": "A0010000004", "market": "cna", "from_day": 20231124, "to_day": 20261125}),
            json!({"full_account": "A0010000004", "market": "cna", "from_day": 20261126, "to_day": 20261125}),
            json!({"full_account": "A0010000004", "market": "fx", "to_day": 20261125}),
            json!({"full_account": "A001", "market": "cna"}),
        ] {
            assert_eq!(
                build_call("pnl.account_days", params.clone(), None).unwrap_err().code(),
                Some(4005),
                "{params}"
            );
        }
    }
}
