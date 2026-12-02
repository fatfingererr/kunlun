//! A stand-in for kunlun-system's manager listener (K24) whose answers a test decides.
//!
//! [`FakeSystem`] speaks the manager frames over plain TCP on a free loopback port (connect
//! with [`crate::Endpoint::Direct`]): it checks the login (any username with the configured
//! password, or a resume token it issued, each usable once), answers `0x82` with a session and a
//! fresh token, pushes the `store.mode` event, echoes heartbeats, and hands every request to the
//! test's handler, whose [`FakeAnswer`] it sends (split into several `0xB0` frames when long),
//! withholds, or answers by closing the connection. The test can push events, close every
//! connection, revoke sessions and forget the tokens it issued (a restarted kunlun-system).

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};

use futures::StreamExt;
use kunlun_common::manager::event::{SessionRevokedEvent, StoreModeEvent};
use kunlun_common::manager::model::{Role, StoreMode, UserStatus, UserView};
use kunlun_common::manager::{
    Call, Event, EventBody, LoginCredential, LoginRequest, LoginResult, ManagerError, Reply, Secret, SessionInfo,
    StoreUnavailableReason, MANAGER_PROTOCOL_VERSION,
};
use kunlun_common::wire::client::Heartbeat;
use kunlun_common::wire::manager::{
    split_response, ManagerDownstream, ManagerEvent, ManagerLoginResponse, ManagerServerCodec, ManagerUpstream,
};
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_util::codec::FramedRead;

/// One request as the fake received it.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeCall {
    /// Correlation number of the frame.
    pub corr: u32,
    /// Operation name.
    pub op: String,
    /// Idempotency key.
    pub request_id: Option<String>,
    /// The parameters.
    pub params: Value,
    /// How many requests with this `request_id` arrived so far, this one included (1 for a
    /// read).
    pub seen: usize,
    /// Connection number (from 1) it arrived on.
    pub conn: usize,
}

/// How the fake answers a request.
#[derive(Debug, Clone)]
pub enum FakeAnswer {
    /// Send this answer.
    Reply(Box<Reply<Value>>),
    /// Never answer.
    Silent,
    /// Close the connection instead of answering.
    Close,
}

impl FakeAnswer {
    /// A success with `result`.
    pub fn ok(result: Value) -> Self {
        FakeAnswer::Reply(Box::new(Reply::ok(result)))
    }

    /// The original result of an earlier attempt.
    pub fn replayed(result: Value) -> Self {
        FakeAnswer::Reply(Box::new(Reply::replayed(result)))
    }

    /// A failure.
    pub fn err(e: ManagerError) -> Self {
        FakeAnswer::Reply(Box::new(Reply::err(e)))
    }

    /// E6100 with `reason` and `retry_after_ms`.
    pub fn store_unavailable(reason: StoreUnavailableReason, retry_after_ms: u64) -> Self {
        Self::err(ManagerError::store_unavailable(
            reason,
            retry_after_ms,
            1_762_300_000_000_000,
        ))
    }
}

/// What the fake saw.
#[derive(Debug, Default)]
pub struct FakeLog {
    /// Logins: `password:<username>` or `resume`.
    pub logins: Vec<String>,
    /// Requests in arrival order.
    pub calls: Vec<FakeCall>,
    /// Heartbeats received.
    pub heartbeats: usize,
    /// Connections accepted.
    pub connections: usize,
}

type Handler = Box<dyn FnMut(&FakeCall) -> FakeAnswer + Send>;

enum Ctl {
    Event(EventBody),
    Close,
}

struct Inner {
    password: Mutex<String>,
    refuse: Mutex<Option<ManagerError>>,
    tokens: Mutex<HashSet<String>>,
    log: Mutex<FakeLog>,
    handler: Mutex<Handler>,
    conns: Mutex<Vec<mpsc::UnboundedSender<Ctl>>>,
    next: Mutex<u64>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_us() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as i64)
        .unwrap_or(0)
}

/// The fake manager listener.
pub struct FakeSystem {
    /// Its address.
    pub addr: SocketAddr,
    inner: Arc<Inner>,
    accept: tokio::task::JoinHandle<()>,
}

impl Drop for FakeSystem {
    fn drop(&mut self) {
        self.accept.abort();
        for c in lock(&self.inner.conns).drain(..) {
            let _ = c.send(Ctl::Close);
        }
    }
}

impl FakeSystem {
    /// Listens on a free loopback port; logins with `password` succeed; every request is
    /// answered `{"result": {}}` until [`FakeSystem::on_call`].
    pub async fn start(password: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind the fake manager listener");
        let addr = listener.local_addr().expect("local address");
        let inner = Arc::new(Inner {
            password: Mutex::new(password.to_string()),
            refuse: Mutex::new(None),
            tokens: Mutex::new(HashSet::new()),
            log: Mutex::new(FakeLog::default()),
            handler: Mutex::new(Box::new(|_| FakeAnswer::ok(Value::Object(Default::default())))),
            conns: Mutex::new(Vec::new()),
            next: Mutex::new(0),
        });
        let i = inner.clone();
        let accept = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let n = {
                    let mut log = lock(&i.log);
                    log.connections += 1;
                    log.connections
                };
                tokio::spawn(serve(i.clone(), stream, n));
            }
        });
        Self { addr, inner, accept }
    }

    /// Decides the answers of the requests that follow.
    pub fn on_call(&self, handler: impl FnMut(&FakeCall) -> FakeAnswer + Send + 'static) {
        *lock(&self.inner.handler) = Box::new(handler);
    }

    /// What the fake saw so far.
    pub fn log(&self) -> MutexGuard<'_, FakeLog> {
        lock(&self.inner.log)
    }

    /// Requests received with `request_id`.
    pub fn calls_with(&self, request_id: &str) -> Vec<FakeCall> {
        self.log()
            .calls
            .iter()
            .filter(|c| c.request_id.as_deref() == Some(request_id))
            .cloned()
            .collect()
    }

    /// Changes the accepted password.
    pub fn set_password(&self, password: &str) {
        *lock(&self.inner.password) = password.to_string();
    }

    /// Refuses every login with `error` (`None`: normal logins again).
    pub fn refuse_logins(&self, error: Option<ManagerError>) {
        *lock(&self.inner.refuse) = error;
    }

    /// Forgets every resume token issued (what a restart of kunlun-system does).
    pub fn forget_tokens(&self) {
        lock(&self.inner.tokens).clear();
    }

    /// Pushes an event to every session.
    pub fn push_event(&self, body: EventBody) {
        lock(&self.inner.conns).retain(|c| c.send(Ctl::Event(body.clone())).is_ok());
    }

    /// Closes every connection.
    pub fn kick(&self) {
        for c in lock(&self.inner.conns).drain(..) {
            let _ = c.send(Ctl::Close);
        }
    }

    /// Sends `session.revoked` with `reason` and closes every connection; the tokens issued so
    /// far stop working.
    pub fn revoke(&self, reason: &str) {
        self.forget_tokens();
        for c in lock(&self.inner.conns).drain(..) {
            let _ = c.send(Ctl::Event(EventBody::SessionRevoked(SessionRevokedEvent {
                reason: reason.to_string(),
            })));
            let _ = c.send(Ctl::Close);
        }
    }
}

/// The session a successful login gets.
fn session(id: u64, username: &str) -> SessionInfo {
    let now = now_us();
    SessionInfo {
        session_id: id,
        user: UserView {
            id: 1,
            username: username.to_string(),
            display_name: String::new(),
            role: Role::Admin,
            status: UserStatus::Active,
            must_change_password: false,
            funds: Vec::new(),
            locked_until_us: None,
            created_us: now,
            created_by: None,
            updated_us: now,
            last_login_us: Some(now),
            version: 1,
        },
        server_time_us: now,
        store_mode: StoreMode::Normal,
        protocol_version: MANAGER_PROTOCOL_VERSION,
    }
}

async fn send(w: &mut tokio::net::tcp::OwnedWriteHalf, msg: &ManagerDownstream) -> bool {
    match msg.to_frame() {
        Ok(f) => w.write_all(&f).await.is_ok(),
        Err(_) => false,
    }
}

fn event(seq: &mut u64, body: EventBody) -> ManagerDownstream {
    *seq += 1;
    let json = Event {
        seq: *seq,
        ts_us: now_us(),
        body,
    }
    .encode()
    .unwrap_or_default();
    ManagerDownstream::Event(ManagerEvent { json: json.into() })
}

/// Checks the login; the session's resume token on success.
fn check_login(inner: &Inner, json: &[u8]) -> Result<(String, Secret), Box<ManagerError>> {
    let login = LoginRequest::decode(json).map_err(|e| Box::new(e.to_error()))?;
    if let Some(e) = lock(&inner.refuse).clone() {
        return Err(Box::new(e));
    }
    let username = match login.credential {
        LoginCredential::Password { username, password } => {
            lock(&inner.log).logins.push(format!("password:{username}"));
            if password.expose() != lock(&inner.password).as_str() {
                return Err(Box::new(
                    ManagerError::from_code(2200, "wrong username or password").with_reason("invalid_credentials"),
                ));
            }
            username
        }
        LoginCredential::Resume { token } => {
            lock(&inner.log).logins.push("resume".into());
            if !lock(&inner.tokens).remove(token.expose()) {
                return Err(Box::new(
                    ManagerError::from_code(2200, "the resume token is unknown or expired")
                        .with_reason("invalid_token"),
                ));
            }
            "admin".to_string()
        }
    };
    let token = {
        let mut n = lock(&inner.next);
        *n += 1;
        format!("{:064x}", *n)
    };
    lock(&inner.tokens).insert(token.clone());
    Ok((username, Secret::new(token)))
}

async fn serve(inner: Arc<Inner>, stream: TcpStream, conn: usize) {
    let _ = stream.set_nodelay(true);
    let (r, mut w) = stream.into_split();
    let mut reader = FramedRead::new(r, ManagerServerCodec);
    let Some(Ok(ManagerUpstream::Login(login))) = reader.next().await else {
        return;
    };
    let (username, token) = match check_login(&inner, &login.json) {
        Ok(ok) => ok,
        Err(e) => {
            let reply: Reply<Value> = Reply::err(*e);
            let json = reply.encode().unwrap_or_default();
            let _ = send(
                &mut w,
                &ManagerDownstream::LoginResponse(ManagerLoginResponse {
                    status: reply.status(),
                    json: json.into(),
                }),
            )
            .await;
            let _ = w.shutdown().await;
            return;
        }
    };
    let result = LoginResult {
        session: session(conn as u64, &username),
        resume_token: token,
        resume_expires_us: now_us() + 300_000_000,
    };
    let json = Reply::ok(result).encode().unwrap_or_default();
    if !send(
        &mut w,
        &ManagerDownstream::LoginResponse(ManagerLoginResponse {
            status: 0,
            json: json.into(),
        }),
    )
    .await
    {
        return;
    }
    let mut seq = 0u64;
    let mode = StoreModeEvent {
        mode: StoreMode::Normal,
        since_us: now_us(),
        reason: None,
        data_mode: None,
        data_restarts: 0,
        launcher_gave_up: false,
    };
    if !send(&mut w, &event(&mut seq, EventBody::StoreMode(mode))).await {
        return;
    }
    let (ctl_tx, mut ctl) = mpsc::unbounded_channel();
    lock(&inner.conns).push(ctl_tx);
    loop {
        tokio::select! {
            c = ctl.recv() => match c {
                Some(Ctl::Event(body)) => {
                    if !send(&mut w, &event(&mut seq, body)).await {
                        return;
                    }
                }
                Some(Ctl::Close) | None => {
                    let _ = w.shutdown().await;
                    return;
                }
            },
            frame = reader.next() => match frame {
                Some(Ok(ManagerUpstream::Request(req))) => {
                    let Ok(call) = Call::decode(&req.json) else {
                        let e = ManagerError::from_code(4005, "not a manager call");
                        let reply: Reply<Value> = Reply::err(e);
                        for f in split_response(req.request_id, reply.status(), &reply.encode().unwrap_or_default()) {
                            let _ = send(&mut w, &ManagerDownstream::Response(f)).await;
                        }
                        continue;
                    };
                    let v = serde_json::to_value(&call.op).unwrap_or(Value::Null);
                    let fake = {
                        let mut log = lock(&inner.log);
                        let seen = match &call.request_id {
                            Some(id) => 1 + log.calls.iter().filter(|c| c.request_id.as_deref() == Some(id)).count(),
                            None => 1,
                        };
                        let fake = FakeCall { corr: req.request_id, op: call.op.name().to_string(), request_id: call.request_id.clone(), params: v["params"].clone(), seen, conn };
                        log.calls.push(fake.clone());
                        fake
                    };
                    let answer = {
                        let mut handler = lock(&inner.handler);
                        (*handler)(&fake)
                    };
                    match answer {
                        FakeAnswer::Reply(mut reply) => {
                            if let Some(e) = reply.error.as_mut() {
                                if e.request_id.is_none() {
                                    e.request_id = call.request_id.clone();
                                }
                            }
                            let json = reply.encode().unwrap_or_default();
                            for f in split_response(req.request_id, reply.status(), &json) {
                                if !send(&mut w, &ManagerDownstream::Response(f)).await {
                                    return;
                                }
                            }
                        }
                        FakeAnswer::Silent => {}
                        FakeAnswer::Close => {
                            let _ = w.shutdown().await;
                            return;
                        }
                    }
                }
                Some(Ok(ManagerUpstream::Heartbeat(_))) => {
                    lock(&inner.log).heartbeats += 1;
                    if !send(&mut w, &ManagerDownstream::Heartbeat(Heartbeat { ts_ms: 1 })).await {
                        return;
                    }
                }
                _ => {
                    let _ = w.shutdown().await;
                    return;
                }
            },
        }
    }
}
