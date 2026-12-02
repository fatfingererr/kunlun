//! One update connection: relay header, hello, then requests and heartbeats until the
//! connection closes, idles or the listener stops.
//!
//! The reader loop decodes upstream frames and answers each request at once; a `file` request
//! runs in its own task ([`super::stream`]). Every answer frame goes through a bounded queue to a
//! writer task, so a client that reads slowly holds up the stream feeding it.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::BytesMut;
use kunlun_common::client_update::TRADING_APP_NAME;
use kunlun_common::wire::client::{CodecError, Heartbeat};
use kunlun_common::wire::relay::{RelayHeader, RELAY_HEADER_LEN, RELAY_HEADER_MAGIC};
use kunlun_common::wire::update::{
    error_json, hello_refusal, split_response, Hello, HelloResult, ManifestReply, ReleaseSummary, UpdateCall,
    UpdateDownstream, UpdateError, UpdateHelloResponse, UpdateReply, UpdateRequest, UpdateServerCodec, UpdateUpstream,
    REASON_BAD_OFFSET, REASON_CATALOG_UNAVAILABLE, REASON_DOWNLOADS_BUSY, REASON_FILE_IN_FLIGHT, REASON_UNKNOWN_APP,
    REASON_UNKNOWN_PATH, REASON_UNKNOWN_VERSION,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, OwnedSemaphorePermit};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::codec::{Decoder, Encoder};
use tracing::{debug, info, warn};

use super::catalog::Release;
use super::stream::{self, FileJob};
use super::{ClientUpdateContext, BUSY_RETRY_AFTER_MS};

/// Depth of a connection's outbound queue (at most this many frames, about 64 KiB each, wait).
const OUTBOUND_QUEUE: usize = 16;

/// Why reading a frame stopped.
#[derive(Debug)]
enum ReadEnd {
    Timeout,
    Closed,
    Bad(String),
}

/// Reads until `buf` holds `n` bytes or `deadline` passes.
async fn fill<R: AsyncRead + Unpin>(r: &mut R, buf: &mut BytesMut, n: usize, deadline: Instant) -> Result<(), ReadEnd> {
    while buf.len() < n {
        match tokio::time::timeout_at(deadline, r.read_buf(buf)).await {
            Err(_) => return Err(ReadEnd::Timeout),
            Ok(Ok(0)) => return Err(ReadEnd::Closed),
            Ok(Ok(_)) => {}
            Ok(Err(e)) => return Err(ReadEnd::Bad(e.to_string())),
        }
    }
    Ok(())
}

/// Reads one upstream frame before `deadline`.
async fn next_frame<R: AsyncRead + Unpin>(
    r: &mut R,
    buf: &mut BytesMut,
    deadline: Instant,
) -> Result<UpdateUpstream, ReadEnd> {
    loop {
        match UpdateServerCodec.decode(buf) {
            Ok(Some(m)) => return Ok(m),
            Ok(None) => {}
            Err(CodecError::Io(e)) => return Err(ReadEnd::Bad(e.to_string())),
            Err(CodecError::Wire(e)) => return Err(ReadEnd::Bad(e.to_string())),
        }
        match tokio::time::timeout_at(deadline, r.read_buf(buf)).await {
            Err(_) => return Err(ReadEnd::Timeout),
            Ok(Ok(0)) => return Err(ReadEnd::Closed),
            Ok(Ok(_)) => {}
            Ok(Err(e)) => return Err(ReadEnd::Bad(e.to_string())),
        }
    }
}

async fn send_now(stream: &mut TcpStream, msg: &UpdateDownstream) {
    let mut out = BytesMut::new();
    if UpdateServerCodec.encode(msg, &mut out).is_ok() {
        let _ = tokio::time::timeout(Duration::from_secs(5), async {
            stream.write_all(&out).await?;
            stream.flush().await
        })
        .await;
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Keeps the open-connection gauge right whichever way [`serve`] ends.
struct OpenGuard(Arc<ClientUpdateContext>);

impl Drop for OpenGuard {
    fn drop(&mut self) {
        self.0.metrics.open.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Serves one accepted connection from `peer`.
pub async fn serve(
    ctx: Arc<ClientUpdateContext>,
    mut stream: TcpStream,
    peer: SocketAddr,
    relay_allowed: bool,
    _permit: OwnedSemaphorePermit,
) {
    ctx.metrics.open.fetch_add(1, Ordering::Relaxed);
    let _open = OpenGuard(ctx.clone());
    let _ = stream.set_nodelay(true);
    let deadline = Instant::now() + Duration::from_millis(ctx.cfg.handshake_timeout_ms);
    let mut buf = BytesMut::with_capacity(4096);
    if let Err(e) = fill(&mut stream, &mut buf, 4, deadline).await {
        debug!("system.update: handshake.ended peer=\"{peer}\" err={e:?}");
        return;
    }
    let client = if buf[..4] == RELAY_HEADER_MAGIC {
        if !relay_allowed {
            ctx.metrics.connection("rejected");
            warn!("system.update: relay.not_allowed peer=\"{peer}\"");
            return;
        }
        if let Err(e) = fill(&mut stream, &mut buf, RELAY_HEADER_LEN, deadline).await {
            warn!("system.update: relay.header.incomplete peer=\"{peer}\" err={e:?}");
            return;
        }
        let head = buf.split_to(RELAY_HEADER_LEN);
        let mut raw = [0u8; RELAY_HEADER_LEN];
        raw.copy_from_slice(&head);
        match RelayHeader::decode(&raw) {
            Ok(h) => h.client_addr(),
            Err(e) => {
                warn!("system.update: relay.header.invalid peer=\"{peer}\" err=\"{e}\"");
                return;
            }
        }
    } else if peer.ip().to_canonical().is_loopback() {
        peer
    } else {
        ctx.metrics.connection("rejected");
        warn!("system.update: relay.header.missing peer=\"{peer}\"");
        return;
    };
    let hello = match next_frame(&mut stream, &mut buf, deadline).await {
        Ok(UpdateUpstream::Hello(h)) => h,
        Ok(other) => {
            ctx.metrics.hello("invalid");
            warn!(
                "system.update: hello.expected client=\"{client}\" got={:?}",
                other.msg_type()
            );
            let e = UpdateError::unsupported("the first frame of an update connection is a hello (0x03)");
            send_now(&mut stream, &hello_refusal(&e)).await;
            return;
        }
        Err(e) => {
            debug!("system.update: hello.not_received client=\"{client}\" err={e:?}");
            return;
        }
    };
    let hello = match answer_hello(&ctx, &hello.json, client).await {
        Ok((hello, result)) => {
            let json = UpdateReply::ok(result)
                .encode()
                .unwrap_or_else(|e| error_json(&UpdateError::internal(format!("cannot encode the answer: {e}"))));
            send_now(
                &mut stream,
                &UpdateDownstream::HelloResponse(UpdateHelloResponse {
                    status: 0,
                    json: json.into(),
                }),
            )
            .await;
            hello
        }
        Err(e) => {
            send_now(&mut stream, &hello_refusal(&e)).await;
            return;
        }
    };
    run_requests(ctx, stream, buf, client, hello).await;
}

/// Checks the hello and finds the newest release for it.
async fn answer_hello(
    ctx: &ClientUpdateContext,
    json: &[u8],
    client: SocketAddr,
) -> Result<(Hello, HelloResult), UpdateError> {
    let hello = Hello::decode(json).inspect_err(|e| {
        ctx.metrics.hello("invalid");
        info!("system.update: hello.invalid client=\"{client}\" err=\"{e}\"");
    })?;
    if hello.app != TRADING_APP_NAME {
        ctx.metrics.hello("invalid");
        info!("system.update: hello.unknown_app client=\"{client}\" app={}", hello.app);
        return Err(
            UpdateError::invalid(format!("this server offers releases of {TRADING_APP_NAME} only"))
                .with_reason(REASON_UNKNOWN_APP),
        );
    }
    let snapshot = ctx.catalog.refresh(false).await;
    if let Some(why) = snapshot.unavailable(&hello.platform) {
        ctx.metrics.hello("unavailable");
        warn!(
            "system.update: hello.unavailable client=\"{client}\" platform={} err=\"{why}\"",
            hello.platform
        );
        return Err(UpdateError::not_ready(why).with_reason(REASON_CATALOG_UNAVAILABLE));
    }
    let latest = snapshot.latest_for(&hello.platform, &hello.target);
    let update_available = latest.is_some_and(|r| r.version() > hello.version);
    ctx.metrics.hello("ok");
    info!(
        "system.update: hello client=\"{client}\" platform={} target={} version={} build={} latest={} update={update_available}",
        hello.platform,
        hello.target,
        hello.version,
        hello.build.as_deref().unwrap_or("-"),
        latest.map_or_else(|| "-".to_string(), |r| r.version().to_string())
    );
    let result = HelloResult {
        server_time_ms: now_ms(),
        current: hello.version,
        latest: latest.map(|r| summary(r)),
        update_available,
    };
    Ok((hello, result))
}

fn summary(r: &Release) -> ReleaseSummary {
    ReleaseSummary {
        version: r.version(),
        published_at: r.manifest.published_at.clone(),
        notes: r.manifest.notes.clone(),
        files: u32::try_from(r.manifest.files.len()).unwrap_or(u32::MAX),
        total_bytes: r.manifest.total_size(),
        manifest_sha256: r.manifest_sha256.clone(),
        signed: r.signature.is_some(),
    }
}

/// State of one connection after its hello.
struct Session {
    ctx: Arc<ClientUpdateContext>,
    hello: Hello,
    client: SocketAddr,
    tx: mpsc::Sender<UpdateDownstream>,
    in_flight: Arc<AtomicBool>,
    stream: Option<JoinHandle<()>>,
}

async fn run_requests(
    ctx: Arc<ClientUpdateContext>,
    stream: TcpStream,
    mut buf: BytesMut,
    client: SocketAddr,
    hello: Hello,
) {
    let (tx, rx) = mpsc::channel::<UpdateDownstream>(OUTBOUND_QUEUE);
    let (mut reader, writer) = stream.into_split();
    let mut writer_task = tokio::spawn(write_loop(writer, rx));
    let idle = Duration::from_millis(ctx.cfg.idle_timeout_ms);
    let shutdown = ctx.shutdown.clone();
    let mut s = Session {
        ctx,
        hello,
        client,
        tx,
        in_flight: Arc::new(AtomicBool::new(false)),
        stream: None,
    };
    let mut deadline = Instant::now() + idle;
    let end = loop {
        tokio::select! {
            _ = shutdown.cancelled() => break "the server is stopping".to_string(),
            _ = &mut writer_task => break "closed by the client".to_string(),
            frame = next_frame(&mut reader, &mut buf, deadline) => match frame {
                Ok(UpdateUpstream::Request(req)) => {
                    deadline = Instant::now() + idle;
                    s.request(req).await;
                }
                Ok(UpdateUpstream::Heartbeat(_)) => {
                    deadline = Instant::now() + idle;
                    let _ = s.tx.send(UpdateDownstream::Heartbeat(Heartbeat { ts_ms: now_ms() })).await;
                }
                Ok(UpdateUpstream::Hello(_)) => break "a second hello on the connection".to_string(),
                // A file streaming to the client keeps the connection alive.
                Err(ReadEnd::Timeout) if s.in_flight.load(Ordering::Acquire) => deadline = Instant::now() + idle,
                Err(ReadEnd::Timeout) => break format!("no request for {} ms", idle.as_millis()),
                Err(ReadEnd::Closed) => break "closed by the client".to_string(),
                Err(ReadEnd::Bad(e)) => break format!("bad frame: {e}"),
            },
        }
    };
    if let Some(t) = s.stream.take() {
        t.abort();
    }
    let Session { tx, hello, .. } = s;
    drop(tx);
    if !writer_task.is_finished() {
        let _ = tokio::time::timeout(Duration::from_secs(2), &mut writer_task).await;
        writer_task.abort();
    }
    debug!(
        "system.update: conn.closed client=\"{client}\" platform={} version={} reason=\"{end}\"",
        hello.platform, hello.version
    );
}

impl Session {
    async fn send_json(&self, request_id: u32, status: u16, json: &[u8]) {
        for frame in split_response(request_id, status, json) {
            if self.tx.send(UpdateDownstream::Response(frame)).await.is_err() {
                return;
            }
        }
    }

    async fn send_error(&self, request_id: u32, e: &UpdateError) {
        self.send_json(request_id, e.status(), &error_json(e)).await;
    }

    async fn request(&mut self, req: UpdateRequest) {
        let call = match UpdateCall::decode(&req.json) {
            Ok(c) => c,
            Err(e) => {
                debug!(
                    "system.update: request.invalid client=\"{}\" id={} err=\"{e}\"",
                    self.client, req.request_id
                );
                self.send_error(req.request_id, &e).await;
                return;
            }
        };
        match call {
            UpdateCall::Manifest { version } => self.manifest(req.request_id, version).await,
            UpdateCall::File { version, path, offset } => self.file(req.request_id, version, path, offset).await,
        }
    }

    fn release(&self, version: kunlun_common::client_update::AppVersion) -> Result<Arc<Release>, UpdateError> {
        self.ctx
            .catalog
            .snapshot()
            .release(&self.hello.platform, version)
            .cloned()
            .ok_or_else(|| {
                UpdateError::invalid(format!("version {version} is not offered for {}", self.hello.platform))
                    .with_reason(REASON_UNKNOWN_VERSION)
            })
    }

    async fn manifest(&self, request_id: u32, version: kunlun_common::client_update::AppVersion) {
        let release = match self.release(version) {
            Ok(r) => r,
            Err(e) => return self.send_error(request_id, &e).await,
        };
        let reply = UpdateReply::ok(ManifestReply {
            manifest: release.manifest_text.clone(),
            signature: release.signature.clone(),
        });
        match reply.encode() {
            Ok(json) => {
                debug!("system.update: manifest client=\"{}\" version={version}", self.client);
                self.send_json(request_id, 0, &json).await;
            }
            Err(e) => {
                self.send_error(
                    request_id,
                    &UpdateError::internal(format!("cannot encode the manifest: {e}")),
                )
                .await
            }
        }
    }

    async fn file(
        &mut self,
        request_id: u32,
        version: kunlun_common::client_update::AppVersion,
        path: String,
        offset: u64,
    ) {
        let platform = self.ctx.platform_label(&self.hello.platform).to_string();
        if self.in_flight.load(Ordering::Acquire) {
            self.ctx.metrics.download(&platform, "busy");
            let e = UpdateError::rate_limited("another file of this connection is still streaming; one file at a time")
                .with_reason(REASON_FILE_IN_FLIGHT);
            return self.send_error(request_id, &e).await;
        }
        let checked = self.release(version).and_then(|release| {
            let size = release.manifest.file(&path).map(|f| f.size).ok_or_else(|| {
                UpdateError::invalid(format!("{path:?} is not a file of version {version}"))
                    .with_reason(REASON_UNKNOWN_PATH)
            })?;
            if offset > size {
                return Err(UpdateError::invalid(format!(
                    "offset {offset} is beyond the end of {path:?} ({size} bytes)"
                ))
                .with_reason(REASON_BAD_OFFSET));
            }
            Ok(release)
        });
        let release = match checked {
            Ok(r) => r,
            Err(e) => {
                self.ctx.metrics.download(&platform, "invalid");
                debug!(
                    "system.update: file.refused client=\"{}\" version={version} path={path:?} err=\"{e}\"",
                    self.client
                );
                return self.send_error(request_id, &e).await;
            }
        };
        let Ok(slot) = self.ctx.downloads.clone().try_acquire_owned() else {
            self.ctx.metrics.download(&platform, "busy");
            info!(
                "system.update: file.busy client=\"{}\" version={version} path={path:?} max_downloads={}",
                self.client, self.ctx.cfg.max_downloads
            );
            let e = UpdateError::rate_limited(format!("all {} download slots are taken", self.ctx.cfg.max_downloads))
                .with_reason(REASON_DOWNLOADS_BUSY)
                .with_retry_after_ms(BUSY_RETRY_AFTER_MS);
            return self.send_error(request_id, &e).await;
        };
        self.in_flight.store(true, Ordering::Release);
        let job = FileJob {
            request_id,
            release,
            path,
            offset,
            client: self.client,
            platform,
            slot,
            in_flight: self.in_flight.clone(),
        };
        self.stream = Some(tokio::spawn(stream::run(self.ctx.clone(), self.tx.clone(), job)));
    }
}

async fn write_loop(mut w: tokio::net::tcp::OwnedWriteHalf, mut rx: mpsc::Receiver<UpdateDownstream>) {
    let mut out = BytesMut::with_capacity(70 * 1024);
    while let Some(msg) = rx.recv().await {
        out.clear();
        if UpdateServerCodec.encode(&msg, &mut out).is_err() {
            continue;
        }
        if w.write_all(&out).await.is_err() {
            return;
        }
    }
    let _ = w.shutdown().await;
}
