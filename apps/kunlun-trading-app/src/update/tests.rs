//! The update end to end against an in-process stand-in for kunlun-system's client-update listener
//! (K29) that serves one release signed with a test key, over plain TCP (`Endpoint::Direct`) or
//! behind TLS like the gateway (`Endpoint::Gateway`), with faults switched on per test: a
//! connection dropped after some data, corrupt file contents, more bytes than a file's size, a
//! stalled file, busy answers, a release withdrawn while it downloads, a wrong announced manifest
//! hash, and a hang-up after the hello like a gateway without updates.
//!
//! The download is driven through [`stage::run`] with short retry pauses, through [`Updater`] and
//! its threads, and through the window ([`TradingApp`]): check, the dot on the settings button,
//! the About window's texts, download, and the refusals (no keys, a lock held elsewhere, an
//! installation directory that cannot be written, a CA certificate or connection settings that
//! cannot be used), and the pause after a server certificate that cannot be verified.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::{Bytes, BytesMut};
use kunlun_client::update::{Endpoint, UpdateTimeouts};
use kunlun_client::{EventWaker, Lang, TrustAnchor};
use kunlun_common::client_update::{
    trusted_comment, AppVersion, ManifestFile, ReleaseNotes, TrustedKeys, UpdateManifest, MANIFEST_FILE,
    MANIFEST_FORMAT, PLATFORM_WINDOWS, SIGNATURE_FILE, TRADING_APP_NAME,
};
use kunlun_common::tls_cert::{generate_ca, issue_server_cert};
use kunlun_common::wire::update::{
    error_json, split_response, Hello, HelloResult, ManifestReply, ReleaseSummary, UpdateCall, UpdateData,
    UpdateDownstream, UpdateError, UpdateHelloResponse, UpdateReply, UpdateServerCodec, UpdateUpstream, MAX_DATA_CHUNK,
    REASON_DOWNLOADS_BUSY, REASON_UNKNOWN_PATH, REASON_UNKNOWN_VERSION,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_util::codec::{Decoder, Encoder};

use super::layout::{partial_path, InstallLayout};
use super::lock::AppLock;
use super::stage::{self, Counters, DownloadFailure, DownloadJob, StageEvent};
use super::state::{self, Phase, UpdateRecord};
use super::updater::{Blocker, Install, UpdateFailure, UpdateStatus, Updater};
use super::{current_version, update_platform};
use crate::app::TradingApp;
use crate::build_info::TARGET;
use crate::config::{AppConfig, ConnectionConfig};

const EXE: &str = "kunlun-trading-app.exe";
const EXE_LEN: usize = 150_000;
const WAIT: Duration = Duration::from_secs(20);

/// The platform of the test releases: this system's, Windows elsewhere (the stage does not care).
pub(crate) fn platform() -> &'static str {
    update_platform().unwrap_or(PLATFORM_WINDOWS)
}

/// The version after the running one.
pub(crate) fn next_version() -> AppVersion {
    let v = current_version();
    AppVersion::new(v.major, v.minor, v.patch + 1)
}

fn hello() -> Hello {
    let mut h = Hello::new(TRADING_APP_NAME, platform(), TARGET, current_version());
    h.lang = Some("en".into());
    h
}

/// A test signing key.
pub(crate) struct TestKey {
    pk: minisign::PublicKey,
    sk: minisign::SecretKey,
}

impl TestKey {
    pub(crate) fn new() -> Self {
        let minisign::KeyPair { pk, sk } = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        Self { pk, sk }
    }

    pub(crate) fn trusted(&self) -> TrustedKeys {
        TrustedKeys::from_pub_files([format!(
            "untrusted comment: minisign public key\n{}\n",
            self.pk.to_base64()
        )])
        .unwrap()
    }

    pub(crate) fn sign(&self, data: &[u8], comment: &str) -> String {
        minisign::sign(
            Some(&self.pk),
            &self.sk,
            Cursor::new(data),
            Some(comment),
            Some("signature from a test key"),
        )
        .unwrap()
        .into_string()
    }
}

/// A release of [`next_version`]: its files, manifest text, signature text, and hello summary.
pub(crate) struct Release {
    version: AppVersion,
    files: Vec<(String, Vec<u8>)>,
    manifest: String,
    signature: String,
    summary: ReleaseSummary,
}

impl Release {
    /// The release signed by `key`: an executable of three data frames, a template, a document in
    /// a folder and an empty file.
    pub(crate) fn signed_by(key: &TestKey) -> Self {
        let version = next_version();
        let mut files: Vec<(String, Vec<u8>)> = vec![
            (EXE.into(), (0..EXE_LEN).map(|i| (i % 251) as u8).collect()),
            (".env.example".into(), b"KUNLUN_GUI_LANG=\n".to_vec()),
            (
                "docs/README.md".into(),
                format!("# kunlun-trading-app {version}\n").into_bytes(),
            ),
            ("empty.txt".into(), Vec::new()),
        ];
        files.sort_by(|a, b| a.0.cmp(&b.0));
        let entries = files
            .iter()
            .map(|(path, c)| ManifestFile {
                path: path.clone(),
                size: c.len() as u64,
                sha256: hex::encode(Sha256::digest(c)),
                exec: path == EXE,
            })
            .collect();
        let manifest = UpdateManifest {
            format: MANIFEST_FORMAT,
            app: TRADING_APP_NAME.into(),
            version,
            platform: platform().into(),
            targets: vec![TARGET.into()],
            published_at: "2026-11-20T08:00:00Z".into(),
            commit: "1a2b3c4".into(),
            entry: EXE.into(),
            env_template: ".env.example".into(),
            notes: Some(ReleaseNotes {
                en: Some("Settings menu, About and updates.".into()),
                zh_cn: Some("新增设置菜单、关于与在线更新。".into()),
            }),
            files: entries,
            build: None,
        };
        let text = serde_json::to_string_pretty(&manifest).unwrap();
        let signature = key.sign(text.as_bytes(), &trusted_comment(&manifest));
        let summary = ReleaseSummary {
            version,
            published_at: manifest.published_at.clone(),
            notes: manifest.notes.clone(),
            files: manifest.files.len() as u32,
            total_bytes: manifest.total_size(),
            manifest_sha256: hex::encode(Sha256::digest(text.as_bytes())),
            signed: true,
        };
        Self {
            version,
            files,
            manifest: text,
            signature,
            summary,
        }
    }

    fn content(&self, path: &str) -> Option<&[u8]> {
        self.files.iter().find(|(p, _)| p == path).map(|(_, c)| c.as_slice())
    }
}

/// Faults of the stand-in, switched on per test.
#[derive(Default)]
pub(crate) struct Faults {
    /// Close the connection after this many data frames of the file `.0`; every time when `.2`
    drop_after: Option<(String, usize, bool)>,
    /// Send the file with a changed last byte this many more times
    corrupt: HashMap<String, u32>,
    /// Send ten bytes more than the file holds
    oversize: Option<String>,
    /// Send one frame of the file, then nothing until the client goes away
    stall: Option<String>,
    /// Answer this many more `file` requests with 6001 `downloads_busy`
    busy: u32,
    /// After this many files were sent whole, the release is no longer offered
    withdraw_after_files: Option<usize>,
    /// Announce another manifest hash in the hello
    wrong_sha: bool,
    /// Close the connection after reading the hello, without an answer
    hang_up: bool,
}

/// The stand-in for K29.
pub(crate) struct FakeK29 {
    pub(crate) addr: String,
    /// CA certificate of the TLS stand-in
    pub(crate) ca_pem: Option<String>,
    faults: Arc<Mutex<Faults>>,
    log: Arc<Mutex<Vec<String>>>,
    sent_whole: Arc<AtomicUsize>,
    _rt: tokio::runtime::Runtime,
}

impl FakeK29 {
    /// Over plain TCP.
    pub(crate) fn plain(release: Release) -> Self {
        Self::start(release, false)
    }

    /// Behind TLS with a certificate for `127.0.0.1` from [`FakeK29::ca_pem`].
    pub(crate) fn tls(release: Release) -> Self {
        Self::start(release, true)
    }

    fn start(release: Release, tls: bool) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let (acceptor, ca_pem) = if tls {
            let (a, ca) = tls_acceptor();
            (Some(a), Some(ca))
        } else {
            (None, None)
        };
        let faults = Arc::new(Mutex::new(Faults::default()));
        let log = Arc::new(Mutex::new(Vec::new()));
        let release = Arc::new(release);
        let sent_whole = Arc::new(AtomicUsize::new(0));
        let (f, l, whole) = (faults.clone(), log.clone(), sent_whole.clone());
        rt.spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                l.lock().unwrap().push("connect".into());
                let (release, f, l, sent_whole, acceptor) =
                    (release.clone(), f.clone(), l.clone(), whole.clone(), acceptor.clone());
                tokio::spawn(async move {
                    match acceptor {
                        Some(acceptor) => {
                            if let Ok(tls) = acceptor.accept(tcp).await {
                                serve(tls, &release, &f, &l, &sent_whole).await;
                            }
                        }
                        None => serve(tcp, &release, &f, &l, &sent_whole).await,
                    }
                });
            }
        });
        Self {
            addr,
            ca_pem,
            faults,
            log,
            sent_whole,
            _rt: rt,
        }
    }

    /// Files sent whole so far, over every connection.
    fn files_sent(&self) -> usize {
        self.sent_whole.load(Ordering::SeqCst)
    }

    pub(crate) fn faults(&self) -> std::sync::MutexGuard<'_, Faults> {
        self.faults.lock().unwrap()
    }

    pub(crate) fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn count(&self, entry: &str) -> usize {
        self.log().iter().filter(|e| *e == entry).count()
    }

    /// `file` requests of `path`, with their offsets.
    fn file_offsets(&self, path: &str) -> Vec<u64> {
        let prefix = format!("file {path} ");
        self.log()
            .iter()
            .filter_map(|e| e.strip_prefix(&prefix).map(|o| o.parse().unwrap()))
            .collect()
    }

    pub(crate) fn direct(&self) -> Endpoint {
        Endpoint::Direct {
            addr: self.addr.clone(),
        }
    }
}

fn tls_acceptor() -> (tokio_rustls::TlsAcceptor, String) {
    let ca = generate_ca("kunlun-trading-app update test CA", 2).unwrap();
    let server = issue_server_cert(&ca, &["localhost".into(), "127.0.0.1".into()], 1).unwrap();
    let chain: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut server.chain_pem.as_bytes())
        .collect::<Result<_, _>>()
        .unwrap();
    let key: PrivateKeyDer<'static> = rustls_pemfile::private_key(&mut server.key_pem.as_bytes())
        .unwrap()
        .unwrap();
    let cfg = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .unwrap();
    (tokio_rustls::TlsAcceptor::from(Arc::new(cfg)), ca.cert_pem)
}

async fn recv<S: AsyncRead + Unpin>(stream: &mut S, buf: &mut BytesMut) -> Option<UpdateUpstream> {
    loop {
        if let Some(m) = UpdateServerCodec.decode(buf).ok()? {
            return Some(m);
        }
        if stream.read_buf(buf).await.ok()? == 0 {
            return None;
        }
    }
}

async fn send<S: AsyncWrite + Unpin>(stream: &mut S, msg: UpdateDownstream) -> bool {
    let mut out = BytesMut::new();
    UpdateServerCodec.encode(&msg, &mut out).unwrap();
    stream.write_all(&out).await.is_ok() && stream.flush().await.is_ok()
}

async fn send_error<S: AsyncWrite + Unpin>(stream: &mut S, request_id: u32, e: &UpdateError) {
    for f in split_response(request_id, e.status(), &error_json(e)) {
        send(stream, UpdateDownstream::Response(f)).await;
    }
}

/// What a `file` request gets, decided under the lock of the faults.
struct FilePlan {
    data: Vec<u8>,
    frames: Option<usize>,
    stall: bool,
}

async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    release: &Release,
    faults: &Mutex<Faults>,
    log: &Mutex<Vec<String>>,
    sent_whole: &AtomicUsize,
) {
    let note = |e: String| log.lock().unwrap().push(e);
    let mut buf = BytesMut::new();
    let Some(UpdateUpstream::Hello(first)) = recv(&mut stream, &mut buf).await else {
        return;
    };
    note("hello".into());
    let withdrawn = || {
        faults
            .lock()
            .unwrap()
            .withdraw_after_files
            .is_some_and(|n| sent_whole.load(Ordering::SeqCst) >= n)
    };
    let (hang_up, wrong_sha) = {
        let f = faults.lock().unwrap();
        (f.hang_up, f.wrong_sha)
    };
    if hang_up {
        return;
    }
    let mut summary = release.summary.clone();
    if wrong_sha {
        summary.manifest_sha256 = "0".repeat(64);
    }
    let current = Hello::decode(&first.json)
        .map(|h| h.version)
        .unwrap_or(current_version());
    let latest = (!withdrawn()).then_some(summary);
    let result = HelloResult {
        server_time_ms: 0,
        current,
        update_available: latest.is_some(),
        latest,
    };
    let json = UpdateReply::ok(result).encode().unwrap();
    send(
        &mut stream,
        UpdateDownstream::HelloResponse(UpdateHelloResponse {
            status: 0,
            json: json.into(),
        }),
    )
    .await;
    let gone = UpdateError::invalid("the version is not offered").with_reason(REASON_UNKNOWN_VERSION);
    loop {
        let Some(msg) = recv(&mut stream, &mut buf).await else {
            return;
        };
        let UpdateUpstream::Request(req) = msg else {
            continue;
        };
        let id = req.request_id;
        match UpdateCall::decode(&req.json).unwrap() {
            UpdateCall::Manifest { version } => {
                note("manifest".into());
                if withdrawn() || version != release.version {
                    send_error(&mut stream, id, &gone).await;
                    continue;
                }
                let reply = UpdateReply::ok(ManifestReply {
                    manifest: release.manifest.clone(),
                    signature: Some(release.signature.clone()),
                });
                for f in split_response(id, 0, &reply.encode().unwrap()) {
                    send(&mut stream, UpdateDownstream::Response(f)).await;
                }
            }
            UpdateCall::File { version, path, offset } => {
                note(format!("file {path} {offset}"));
                if withdrawn() || version != release.version {
                    send_error(&mut stream, id, &gone).await;
                    continue;
                }
                let Some(content) = release.content(&path) else {
                    send_error(
                        &mut stream,
                        id,
                        &UpdateError::invalid("no such file").with_reason(REASON_UNKNOWN_PATH),
                    )
                    .await;
                    continue;
                };
                let plan = {
                    let mut f = faults.lock().unwrap();
                    if f.busy > 0 {
                        f.busy -= 1;
                        None
                    } else {
                        let mut data = content.to_vec();
                        if let Some(n) = f.corrupt.get_mut(&path).filter(|n| **n > 0) {
                            *n -= 1;
                            if let Some(last) = data.last_mut() {
                                *last ^= 0xFF;
                            }
                        }
                        if f.oversize.as_deref() == Some(path.as_str()) {
                            data.extend_from_slice(&[0u8; 10]);
                        }
                        let mut frames = None;
                        if let Some((p, n, every_time)) = f.drop_after.clone() {
                            if p == path {
                                frames = Some(n);
                                if !every_time {
                                    f.drop_after = None;
                                }
                            }
                        }
                        let stall = f.stall.as_deref() == Some(path.as_str());
                        Some(FilePlan { data, frames, stall })
                    }
                };
                let Some(plan) = plan else {
                    let busy = UpdateError::rate_limited("all download slots are taken")
                        .with_reason(REASON_DOWNLOADS_BUSY)
                        .with_retry_after_ms(20);
                    send_error(&mut stream, id, &busy).await;
                    continue;
                };
                let rest = &plan.data[(offset as usize).min(plan.data.len())..];
                if rest.is_empty() {
                    send(
                        &mut stream,
                        UpdateDownstream::Data(UpdateData {
                            request_id: id,
                            offset,
                            is_last: true,
                            data: Bytes::new(),
                        }),
                    )
                    .await;
                    sent_whole.fetch_add(1, Ordering::SeqCst);
                    continue;
                }
                let n = rest.len().div_ceil(MAX_DATA_CHUNK);
                for (i, piece) in rest.chunks(MAX_DATA_CHUNK).enumerate() {
                    if plan.frames == Some(i) {
                        return;
                    }
                    let data = UpdateData {
                        request_id: id,
                        offset: offset + (i * MAX_DATA_CHUNK) as u64,
                        is_last: i + 1 == n,
                        data: Bytes::copy_from_slice(piece),
                    };
                    if !send(&mut stream, UpdateDownstream::Data(data)).await {
                        return;
                    }
                    if plan.stall {
                        while recv(&mut stream, &mut buf).await.is_some() {}
                        return;
                    }
                }
                sent_whole.fetch_add(1, Ordering::SeqCst);
            }
        }
    }
}

fn quick() -> UpdateTimeouts {
    UpdateTimeouts {
        connect: Duration::from_secs(5),
        read: Duration::from_secs(5),
    }
}

fn job(
    layout: &InstallLayout,
    endpoint: Endpoint,
    release_summary: &ReleaseSummary,
    keys: &TrustedKeys,
) -> DownloadJob {
    DownloadJob {
        layout: layout.clone(),
        endpoint,
        hello: hello(),
        offer: release_summary.clone(),
        keys: keys.clone(),
        timeouts: quick(),
        retry_delays: vec![Duration::from_millis(10); 3],
    }
}

/// Runs `job`; returns the result and the phase changes reported.
fn run(job: &DownloadJob) -> (Result<stage::StagedRelease, DownloadFailure>, Vec<StageEvent>, Counters) {
    let counters = Counters::default();
    let mut events = Vec::new();
    let result = stage::run(job, &counters, &AtomicBool::new(false), &mut |e| events.push(e));
    (result, events, counters)
}

fn staged_bytes(layout: &InstallLayout, version: AppVersion, path: &str) -> Vec<u8> {
    std::fs::read(super::layout::staged_path(&layout.staging_dir(version), path)).unwrap()
}

fn assert_staged(layout: &InstallLayout, release: &Release) {
    for (path, content) in &release.files {
        assert_eq!(&staged_bytes(layout, release.version, path), content, "{path}");
    }
    let staging = layout.staging_dir(release.version);
    assert_eq!(
        std::fs::read_to_string(staging.join(MANIFEST_FILE)).unwrap(),
        release.manifest
    );
    assert_eq!(
        std::fs::read_to_string(staging.join(SIGNATURE_FILE)).unwrap(),
        release.signature
    );
    assert!(!partial_path(&staging, EXE).exists());
}

#[test]
fn a_release_is_staged_verified_recorded_and_ready_at_the_next_start() {
    let key = TestKey::new();
    let release = Release::signed_by(&key);
    let summary = release.summary.clone();
    let version = release.version;
    let k29 = FakeK29::plain(Release::signed_by_same(&release));
    let dir = tempfile::tempdir().unwrap();
    let layout = InstallLayout::new(dir.path());
    // A staging directory of another version and its state are stale.
    let stale = layout.staging_dir(AppVersion::new(9, 9, 9));
    std::fs::create_dir_all(&stale).unwrap();
    std::fs::write(stale.join("x"), b"old").unwrap();

    let (result, events, counters) = run(&job(&layout, k29.direct(), &summary, &key.trusted()));
    let staged = result.unwrap();
    assert_eq!((staged.from, staged.to), (current_version(), version));
    assert_eq!(staged.dir, layout.staging_dir(version));
    assert_eq!(events, [StageEvent::Verifying]);
    let progress = counters.snapshot();
    assert_eq!(
        (progress.done, progress.total, progress.file, progress.files),
        (summary.total_bytes, summary.total_bytes, 4, 4)
    );
    assert_eq!(progress.percent(), 100);
    assert_staged(&layout, &release);
    assert!(!stale.exists(), "the other version's staging directory was removed");
    let record = state::load(&layout.state_file()).unwrap().unwrap();
    assert_eq!(
        (record.phase, record.from, record.to),
        (Phase::Staged, current_version(), version)
    );
    assert_eq!(k29.file_offsets(EXE), [0]);

    // A second run finds everything staged and asks for no file.
    let (again, _, _) = run(&job(&layout, k29.direct(), &summary, &key.trusted()));
    again.unwrap();
    assert_eq!(k29.file_offsets(EXE), [0], "nothing downloaded twice");

    // The next start finds the staged release ready.
    let updater = Updater::new(Install::open(Some(dir.path())), Some(key.trusted()), Some(platform()));
    assert_eq!(updater.status(), &UpdateStatus::Ready(version));
    assert_eq!(updater.staged().map(|s| s.to), Some(version));
    assert!(updater.newer_known());
    drop(updater);
    // ... unless a staged file changed since, or the state names another running version.
    std::fs::write(
        super::layout::staged_path(&layout.staging_dir(version), "docs/README.md"),
        b"changed",
    )
    .unwrap();
    let updater = Updater::new(Install::open(Some(dir.path())), Some(key.trusted()), Some(platform()));
    assert_eq!(updater.status(), &UpdateStatus::Idle);
    drop(updater);
    state::store(
        &layout.state_file(),
        &UpdateRecord::new(Phase::Staged, AppVersion::new(0, 0, 0), version),
    )
    .unwrap();
    let updater = Updater::new(Install::open(Some(dir.path())), Some(key.trusted()), Some(platform()));
    assert_eq!(updater.status(), &UpdateStatus::Idle);
}

impl Release {
    /// The same release again (the stand-in owns its copy).
    fn signed_by_same(other: &Release) -> Self {
        Self {
            version: other.version,
            files: other.files.clone(),
            manifest: other.manifest.clone(),
            signature: other.signature.clone(),
            summary: other.summary.clone(),
        }
    }
}

#[test]
fn a_dropped_connection_resumes_from_the_partial_file() {
    let key = TestKey::new();
    let release = Release::signed_by(&key);
    let k29 = FakeK29::plain(Release::signed_by_same(&release));
    k29.faults().drop_after = Some((EXE.into(), 1, false));
    let dir = tempfile::tempdir().unwrap();
    let layout = InstallLayout::new(dir.path());
    let (result, events, _) = run(&job(&layout, k29.direct(), &release.summary, &key.trusted()));
    result.unwrap();
    assert_eq!(
        events,
        [
            StageEvent::Retrying { attempt: 1, of: 3 },
            StageEvent::Downloading,
            StageEvent::Verifying
        ]
    );
    assert_eq!(
        k29.file_offsets(EXE),
        [0, MAX_DATA_CHUNK as u64],
        "resumed after the first frame"
    );
    assert_eq!(k29.count("hello"), 2);
    assert_staged(&layout, &release);
}

#[test]
fn a_file_that_fails_its_check_is_downloaded_once_more() {
    let key = TestKey::new();
    let release = Release::signed_by(&key);
    let k29 = FakeK29::plain(Release::signed_by_same(&release));
    k29.faults().corrupt.insert(EXE.into(), 1);
    let dir = tempfile::tempdir().unwrap();
    let layout = InstallLayout::new(dir.path());
    let (result, events, _) = run(&job(&layout, k29.direct(), &release.summary, &key.trusted()));
    result.unwrap();
    assert_eq!(events, [StageEvent::Verifying], "no lost connection");
    assert_eq!(k29.file_offsets(EXE), [0, 0]);
    assert_staged(&layout, &release);
}

#[test]
fn a_file_that_fails_its_check_twice_removes_the_staging_directory() {
    let key = TestKey::new();
    let release = Release::signed_by(&key);
    let k29 = FakeK29::plain(Release::signed_by_same(&release));
    k29.faults().corrupt.insert(EXE.into(), 2);
    let dir = tempfile::tempdir().unwrap();
    let layout = InstallLayout::new(dir.path());
    let (result, _, _) = run(&job(&layout, k29.direct(), &release.summary, &key.trusted()));
    assert!(matches!(result, Err(DownloadFailure::Corrupt(_))), "{result:?}");
    assert!(!layout.staging_dir(release.version).exists());
    assert!(state::load(&layout.state_file()).unwrap().is_none());
    assert_eq!(k29.file_offsets(EXE), [0, 0]);
}

#[test]
fn a_signature_of_an_untrusted_key_removes_the_staging_directory_without_retry() {
    let key = TestKey::new();
    let release = Release::signed_by(&key);
    let k29 = FakeK29::plain(Release::signed_by_same(&release));
    let dir = tempfile::tempdir().unwrap();
    let layout = InstallLayout::new(dir.path());
    // Something left from an earlier download of the same version.
    let staging = layout.staging_dir(release.version);
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::write(partial_path(&staging, EXE), b"partial").unwrap();
    let stranger = TestKey::new();
    let (result, events, _) = run(&job(&layout, k29.direct(), &release.summary, &stranger.trusted()));
    let err = result.unwrap_err();
    assert!(
        matches!(&err, DownloadFailure::Security(t) if t.contains("not a trusted key")),
        "{err:?}"
    );
    assert!(err.discards_staging());
    assert!(events.is_empty(), "no retry");
    assert_eq!((k29.count("connect"), k29.count("manifest")), (1, 1));
    assert!(k29.file_offsets(EXE).is_empty());
    assert!(!staging.exists());

    // A manifest whose hash is not the one announced is refused the same way.
    k29.faults().wrong_sha = true;
    let (result, _, _) = run(&job(&layout, k29.direct(), &release.summary, &key.trusted()));
    assert!(
        matches!(&result, Err(DownloadFailure::Security(t)) if t.contains("announced")),
        "{result:?}"
    );
}

#[test]
fn a_release_withdrawn_while_it_downloads_removes_the_staging_directory() {
    let key = TestKey::new();
    let release = Release::signed_by(&key);
    let k29 = FakeK29::plain(Release::signed_by_same(&release));
    k29.faults().withdraw_after_files = Some(1);
    let dir = tempfile::tempdir().unwrap();
    let layout = InstallLayout::new(dir.path());
    let (result, _, _) = run(&job(&layout, k29.direct(), &release.summary, &key.trusted()));
    assert!(matches!(result, Err(DownloadFailure::Withdrawn)), "{result:?}");
    assert!(!layout.staging_dir(release.version).exists());
}

#[test]
fn more_bytes_than_the_manifest_size_stop_the_download() {
    let key = TestKey::new();
    let release = Release::signed_by(&key);
    let k29 = FakeK29::plain(Release::signed_by_same(&release));
    k29.faults().oversize = Some(EXE.into());
    let dir = tempfile::tempdir().unwrap();
    let layout = InstallLayout::new(dir.path());
    let (result, events, _) = run(&job(&layout, k29.direct(), &release.summary, &key.trusted()));
    assert!(
        matches!(&result, Err(DownloadFailure::SizeExceeded(p)) if p == EXE),
        "{result:?}"
    );
    assert!(events.is_empty());
    let staging = layout.staging_dir(release.version);
    assert!(!partial_path(&staging, EXE).exists(), "the overlong file was removed");
    assert!(staging.join(MANIFEST_FILE).exists(), "the rest is kept");
}

#[test]
fn cancelling_keeps_the_partial_file_for_the_next_run() {
    let key = TestKey::new();
    let release = Release::signed_by(&key);
    let k29 = FakeK29::plain(Release::signed_by_same(&release));
    k29.faults().stall = Some(EXE.into());
    let dir = tempfile::tempdir().unwrap();
    let layout = InstallLayout::new(dir.path());
    let job = job(&layout, k29.direct(), &release.summary, &key.trusted());
    let cancel = AtomicBool::new(false);
    let (result, stopped_in) = std::thread::scope(|scope| {
        let cancelled_at = scope.spawn(|| {
            // Cancel once the stalled executable has sent its first frame.
            let deadline = Instant::now() + WAIT;
            while k29.file_offsets(EXE).is_empty() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            std::thread::sleep(Duration::from_millis(200));
            cancel.store(true, Ordering::Release);
            Instant::now()
        });
        let result = stage::run(&job, &Counters::default(), &cancel, &mut |_| {});
        (result, cancelled_at.join().unwrap().elapsed())
    });
    assert!(matches!(result, Err(DownloadFailure::Cancelled)), "{result:?}");
    assert!(
        stopped_in < Duration::from_secs(2),
        "stopped {stopped_in:?} after the cancel"
    );
    let partial = partial_path(&layout.staging_dir(release.version), EXE);
    assert_eq!(std::fs::metadata(&partial).unwrap().len(), MAX_DATA_CHUNK as u64);

    k29.faults().stall = None;
    let (result, _, _) = run(&job);
    result.unwrap();
    assert_eq!(k29.file_offsets(EXE), [0, MAX_DATA_CHUNK as u64]);
    assert_staged(&layout, &release);
}

#[test]
fn a_busy_server_is_waited_for_without_counting_a_lost_connection() {
    let key = TestKey::new();
    let release = Release::signed_by(&key);
    let k29 = FakeK29::plain(Release::signed_by_same(&release));
    k29.faults().busy = 2;
    let dir = tempfile::tempdir().unwrap();
    let layout = InstallLayout::new(dir.path());
    let (result, events, _) = run(&job(&layout, k29.direct(), &release.summary, &key.trusted()));
    result.unwrap();
    assert_eq!(events, [StageEvent::Verifying]);
    assert_eq!(k29.count("connect"), 1, "asked again on the same connection");
    assert_eq!(
        k29.file_offsets(".env.example"),
        [0, 0, 0],
        "the first file was asked for until a slot was free"
    );
}

#[test]
fn lost_connections_are_retried_three_times_and_keep_what_arrived() {
    let key = TestKey::new();
    let release = Release::signed_by(&key);
    let k29 = FakeK29::plain(Release::signed_by_same(&release));
    k29.faults().drop_after = Some((EXE.into(), 0, true));
    let dir = tempfile::tempdir().unwrap();
    let layout = InstallLayout::new(dir.path());
    let (result, events, _) = run(&job(&layout, k29.direct(), &release.summary, &key.trusted()));
    let err = result.unwrap_err();
    assert!(matches!(err, DownloadFailure::Lost(_)), "{err:?}");
    assert!(!err.discards_staging());
    let retries: Vec<StageEvent> = events
        .into_iter()
        .filter(|e| matches!(e, StageEvent::Retrying { .. }))
        .collect();
    assert_eq!(
        retries,
        (1..=3)
            .map(|attempt| StageEvent::Retrying { attempt, of: 3 })
            .collect::<Vec<_>>()
    );
    assert_eq!(k29.count("connect"), 4);
    // The files before it stay staged.
    assert_eq!(
        staged_bytes(&layout, release.version, ".env.example"),
        release.content(".env.example").unwrap()
    );
    assert!(matches!(UpdateFailure::of_download(&err), UpdateFailure::Lost));
}

#[test]
fn a_connection_that_never_got_an_answer_is_not_retried() {
    let key = TestKey::new();
    let release = Release::signed_by(&key);
    // A server that hangs up after the hello, as a gateway without update connections does.
    let k29 = FakeK29::plain(Release::signed_by_same(&release));
    k29.faults().hang_up = true;
    let dir = tempfile::tempdir().unwrap();
    let layout = InstallLayout::new(dir.path());
    let (result, events, _) = run(&job(&layout, k29.direct(), &release.summary, &key.trusted()));
    let err = result.unwrap_err();
    assert!(matches!(err, DownloadFailure::Unreachable(_)), "{err:?}");
    assert_eq!(UpdateFailure::of_download(&err), UpdateFailure::NoAnswer);
    assert!(events.is_empty());
    assert_eq!(k29.count("connect"), 1, "one connection only");
}

#[test]
fn downloads_are_refused_without_keys_or_without_a_writable_folder() {
    let dir = tempfile::tempdir().unwrap();
    let key = TestKey::new();
    let verified = Endpoint::Gateway {
        addr: "127.0.0.1:8888".into(),
        trust: TrustAnchor::CaPemFile("ca.pem".into()),
        backup_ports: Vec::new(),
    };

    let mut updater = Updater::new(Install::open(Some(dir.path())), Some(key.trusted()), Some(platform()));
    assert_eq!(updater.download_blocker(), None);
    assert!(updater.can_check());

    // A second App in the same folder.
    let second = Updater::new(Install::open(Some(dir.path())), Some(key.trusted()), Some(platform()));
    assert_eq!(second.download_blocker(), Some(Blocker::OtherInstance));
    let waker: EventWaker = Arc::new(|| {});
    let mut second = second;
    assert_eq!(
        second.start_download(verified.clone(), Lang::En, waker.clone()),
        Err(Blocker::OtherInstance)
    );
    assert!(second.can_check(), "checking stays possible");
    drop(second);
    drop(updater);

    let no_keys = Updater::new(Install::open(Some(dir.path())), None, Some(platform()));
    assert_eq!(no_keys.download_blocker(), Some(Blocker::NoKeys));
    drop(no_keys);

    let file = dir.path().join("a-file");
    std::fs::write(&file, b"x").unwrap();
    let read_only = Updater::new(Install::open(Some(&file)), Some(key.trusted()), Some(platform()));
    assert_eq!(read_only.download_blocker(), Some(Blocker::ReadOnly));
    let unknown = Updater::new(Install::open(None), Some(key.trusted()), Some(platform()));
    assert_eq!(unknown.download_blocker(), Some(Blocker::UnknownDir));
    let elsewhere = Updater::new(Install::open(Some(dir.path())), Some(key.trusted()), None);
    assert_eq!(elsewhere.download_blocker(), Some(Blocker::Platform));
    assert!(!elsewhere.can_check() && elsewhere.hello(Lang::En).is_none());
    assert!(
        Updater::unprepared().download_blocker().is_some(),
        "an updater without a folder downloads nothing"
    );
    // A check the window cannot start fails at once, like a check that failed.
    updater = Updater::unprepared();
    updater.refuse(UpdateFailure::Ca);
    assert_eq!(
        updater.status(),
        &UpdateStatus::Failed {
            failure: UpdateFailure::Ca,
            offer: None
        }
    );
    assert!(!updater.take_certificate_failure(), "no certificate was looked at");
}

/// Polls `updater` until `done`.
fn wait_for(updater: &mut Updater, what: &str, done: impl Fn(&UpdateStatus) -> bool) {
    let waker: EventWaker = Arc::new(|| {});
    let deadline = Instant::now() + WAIT;
    loop {
        updater.poll(&waker);
        if done(updater.status()) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}: {:?}",
            updater.status()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn the_updater_checks_downloads_cancels_and_checks_again_after_a_withdrawal() {
    let key = TestKey::new();
    let release = Release::signed_by(&key);
    let version = release.version;
    let k29 = FakeK29::plain(Release::signed_by_same(&release));
    let dir = tempfile::tempdir().unwrap();
    let waker: EventWaker = Arc::new(|| {});
    let mut updater = Updater::new(Install::open(Some(dir.path())), Some(key.trusted()), Some(platform()))
        .with_retry_delays(vec![Duration::from_millis(10); 3])
        .with_timeouts(quick());
    assert_eq!(updater.status(), &UpdateStatus::Idle);
    assert!(!updater.newer_known());

    updater.start_check(k29.direct(), Lang::ZhCn, waker.clone(), false);
    assert_eq!(updater.status(), &UpdateStatus::Checking);
    assert!(!updater.can_check(), "one check at a time");
    wait_for(&mut updater, "the check", |s| !matches!(s, UpdateStatus::Checking));
    assert_eq!(updater.status(), &UpdateStatus::Available(release.summary.clone()));
    assert!(updater.newer_known());

    // Cancelled while the executable stalls: back to the offer, with the partial file kept.
    k29.faults().stall = Some(EXE.into());
    updater.start_download(k29.direct(), Lang::ZhCn, waker.clone()).unwrap();
    assert!(updater.busy() && matches!(updater.status(), UpdateStatus::Downloading(_)));
    let deadline = Instant::now() + WAIT;
    while k29.file_offsets(EXE).is_empty() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(100));
    assert!(updater.progress().is_some_and(|p| p.done > 0 && p.files == 4));
    updater.cancel_download();
    wait_for(&mut updater, "the cancel", |s| matches!(s, UpdateStatus::Available(_)));
    assert!(!updater.busy());

    // Downloaded to the end.
    k29.faults().stall = None;
    updater.start_download(k29.direct(), Lang::ZhCn, waker.clone()).unwrap();
    wait_for(&mut updater, "the download", |s| {
        matches!(s, UpdateStatus::Ready(_) | UpdateStatus::Failed { .. })
    });
    assert_eq!(updater.status(), &UpdateStatus::Ready(version));
    assert_eq!(
        updater.staged().map(|s| s.dir.clone()),
        Some(InstallLayout::new(dir.path()).staging_dir(version))
    );
    assert!(updater.newer_known());

    // A check that offers the staged version stays ready.
    updater.start_check(k29.direct(), Lang::En, waker.clone(), false);
    wait_for(&mut updater, "the second check", |s| {
        !matches!(s, UpdateStatus::Checking)
    });
    assert_eq!(updater.status(), &UpdateStatus::Ready(version));

    // Withdrawn after the first file of the next download: the staging directory goes and a
    // check runs again by itself, which finds nothing newer and forgets the staged release.
    let layout = InstallLayout::new(dir.path());
    stage::discard(&layout, version);
    let mut updater = {
        drop(updater);
        let mut u =
            Updater::new(Install::open(Some(dir.path())), Some(key.trusted()), Some(platform())).with_timeouts(quick());
        u.start_check(k29.direct(), Lang::En, waker.clone(), false);
        wait_for(&mut u, "the check", |s| !matches!(s, UpdateStatus::Checking));
        u
    };
    k29.faults().withdraw_after_files = Some(k29.files_sent() + 1);
    updater.start_download(k29.direct(), Lang::En, waker.clone()).unwrap();
    wait_for(&mut updater, "the check after the withdrawal", |s| {
        matches!(s, UpdateStatus::UpToDate | UpdateStatus::Failed { .. })
    });
    assert_eq!(updater.status(), &UpdateStatus::UpToDate);
    assert!(!updater.newer_known());
    assert!(!layout.staging_dir(version).exists());
}

#[test]
fn a_failed_check_names_its_reason_and_an_automatic_one_stays_quiet() {
    let key = TestKey::new();
    let k29 = FakeK29::plain(Release::signed_by(&key));
    k29.faults().hang_up = true;
    let waker: EventWaker = Arc::new(|| {});
    let mut updater = Updater::new(
        Install::Unavailable(Blocker::UnknownDir),
        Some(key.trusted()),
        Some(platform()),
    )
    .with_timeouts(quick());
    updater.start_check(k29.direct(), Lang::En, waker.clone(), false);
    wait_for(&mut updater, "the check", |s| !matches!(s, UpdateStatus::Checking));
    assert_eq!(
        updater.status(),
        &UpdateStatus::Failed {
            failure: UpdateFailure::NoAnswer,
            offer: None
        }
    );
    updater.start_check(k29.direct(), Lang::En, waker.clone(), true);
    wait_for(&mut updater, "the automatic check", |s| {
        !matches!(s, UpdateStatus::Checking)
    });
    assert_eq!(updater.status(), &UpdateStatus::Idle);
    assert_eq!(k29.count("hello"), 2, "one connection per check, no retry");
}

// ------------------------------------------------------------------------------- the window

/// Texts drawn by the last of three frames (a new window takes a frame to size itself).
pub(crate) fn texts(ctx: &egui::Context, app: &mut TradingApp) -> Vec<String> {
    fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1360.0, 860.0));
    let mut out = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| app.frame(ctx),
    );
    for _ in 0..2 {
        out = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| app.frame(ctx),
        );
    }
    let mut found = Vec::new();
    for clipped in &out.shapes {
        walk(&clipped.shape, &mut found);
    }
    found
}

fn wait_app(app: &mut TradingApp, what: &str, done: impl Fn(&TradingApp) -> bool) {
    let deadline = Instant::now() + WAIT;
    loop {
        app.poll_update();
        if done(app) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}: {:?}",
            app.updater.status()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn lookup(vars: Vec<(&'static str, String)>) -> impl Fn(&str) -> Option<String> {
    move |k| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone())
}

#[test]
fn the_window_checks_through_the_connection_settings_shows_the_dot_and_downloads() {
    let key = TestKey::new();
    let release = Release::signed_by(&key);
    let version = release.version.to_string();
    let k29 = FakeK29::tls(Release::signed_by_same(&release));
    let dir = tempfile::tempdir().unwrap();
    let install = dir.path().join("install");
    std::fs::create_dir_all(&install).unwrap();
    let ca_file = dir.path().join("certs").join("ca.pem");
    std::fs::create_dir_all(ca_file.parent().unwrap()).unwrap();
    std::fs::write(&ca_file, k29.ca_pem.as_ref().unwrap()).unwrap();

    let ctx = egui::Context::default();
    let cfg =
        AppConfig::for_test(|_| None, dir.path()).with_connection(ConnectionConfig::for_test(&k29.addr, &ca_file, &[]));
    let updater =
        Updater::new(Install::open(Some(&install)), Some(key.trusted()), Some(platform())).with_timeouts(quick());
    let mut app = TradingApp::new(&ctx, cfg, Default::default(), None).with_updater(updater);
    assert!(!app.update_available);
    assert_eq!(
        app.update_endpoint(),
        Some(Endpoint::Gateway {
            addr: k29.addr.clone(),
            trust: TrustAnchor::CaPemFile(ca_file.clone()),
            backup_ports: Vec::new()
        })
    );
    app.about_open = true;
    let shown = texts(&ctx, &mut app);
    assert!(shown.iter().any(|t| t == "Check for updates"), "{shown:?}");
    // The About window shows the connection settings read only, as a table of labels and values.
    for text in [
        "Server".to_string(),
        k29.addr.clone(),
        "CA certificate".to_string(),
        ca_file.display().to_string(),
        "CA name".to_string(),
        "CN=kunlun-trading-app update test CA".to_string(),
        "CA expires".to_string(),
    ] {
        assert!(shown.contains(&text), "{text:?} in {shown:?}");
    }

    // The check goes to the server of the connection settings, verified with their CA certificate.
    app.check_for_update();
    wait_app(&mut app, "the check", |a| {
        !matches!(a.updater.status(), UpdateStatus::Checking)
    });
    assert!(
        matches!(app.updater.status(), UpdateStatus::Available(_)),
        "{:?}",
        app.updater.status()
    );
    assert!(app.update_available, "the settings button carries the dot");
    let shown = texts(&ctx, &mut app);
    for line in [format!("Version {version} is available"), "Download".into()] {
        assert!(shown.contains(&line), "{line:?} in {shown:?}");
    }
    assert!(shown.iter().any(|t| t.starts_with("Download size: ")), "{shown:?}");
    assert!(
        !shown.iter().any(|t| t.contains("Settings menu, About and updates.")),
        "the release notes are not shown: {shown:?}"
    );

    // Without the CA certificate, checked again by the button, nothing connects.
    let hellos = k29.count("connect");
    std::fs::remove_file(&ca_file).unwrap();
    app.check_for_update();
    assert_eq!(
        app.updater.status(),
        &UpdateStatus::Failed {
            failure: UpdateFailure::Ca,
            offer: None
        }
    );
    assert!(!app.update_available);
    assert_eq!(
        (app.update_endpoint(), app.download_blocker()),
        (None, Some(Blocker::Connection))
    );
    assert_eq!(app.download_update(), Err(Blocker::Connection));
    let shown = texts(&ctx, &mut app);
    assert!(
        shown
            .iter()
            .any(|t| t == "Update failed: the CA certificate cannot be used; contact your operator"),
        "{shown:?}"
    );
    assert!(shown.iter().any(|t| t == "Cannot log in: the certificate file needed to connect to the server (ca.pem) is not in the App's folder"), "{shown:?}");
    assert_eq!(k29.count("connect"), hellos, "nothing connected");

    // Put back, it is used by the next check, and the download runs to the end; the window says so
    // in Chinese.
    std::fs::write(&ca_file, k29.ca_pem.as_ref().unwrap()).unwrap();
    app.check_for_update();
    wait_app(&mut app, "the check with the certificate back", |a| {
        !matches!(a.updater.status(), UpdateStatus::Checking)
    });
    assert!(
        matches!(app.updater.status(), UpdateStatus::Available(_)),
        "{:?}",
        app.updater.status()
    );
    app.download_update().unwrap();
    wait_app(&mut app, "the download", |a| {
        matches!(a.updater.status(), UpdateStatus::Ready(_) | UpdateStatus::Failed { .. })
    });
    assert_eq!(app.updater.status(), &UpdateStatus::Ready(release.version));
    assert!(app.update_available);
    app.lang = Lang::ZhCn;
    let shown = texts(&ctx, &mut app);
    for line in [
        "检查更新".to_string(),
        format!("有新版本 {version}"),
        "已准备安装".into(),
    ] {
        assert!(shown.contains(&line), "{line:?} in {shown:?}");
    }
    let layout = InstallLayout::new(&install);
    assert_eq!(
        state::load(&layout.state_file()).unwrap().map(|r| r.phase),
        Some(Phase::Staged)
    );

    // Another App started from the same folder cannot download.
    let other = Updater::new(Install::open(Some(&install)), Some(key.trusted()), Some(platform()));
    assert_eq!(other.download_blocker(), Some(Blocker::OtherInstance));
    assert!(AppLock::acquire(&layout).is_err());
}

#[test]
fn a_certificate_failure_of_a_check_pauses_the_checks_and_the_logins() {
    let key = TestKey::new();
    let k29 = FakeK29::tls(Release::signed_by(&key));
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    // A CA certificate, but not the one of this server.
    std::fs::write(&ca_file, generate_ca("another CA", 2).unwrap().cert_pem).unwrap();
    let ctx = egui::Context::default();
    let cfg =
        AppConfig::for_test(|_| None, dir.path()).with_connection(ConnectionConfig::for_test(&k29.addr, &ca_file, &[]));
    let updater = Updater::new(
        Install::Unavailable(Blocker::UnknownDir),
        Some(key.trusted()),
        Some(platform()),
    )
    .with_timeouts(quick());
    let mut app = TradingApp::new(&ctx, cfg, Default::default(), None).with_updater(updater);
    app.check_for_update();
    wait_app(&mut app, "the check", |a| {
        !matches!(a.updater.status(), UpdateStatus::Checking)
    });
    assert_eq!(
        app.updater.status(),
        &UpdateStatus::Failed {
            failure: UpdateFailure::Certificate,
            offer: None
        }
    );
    let left = app.cooldown_left_s(crate::model::timefmt::now_us());
    assert!(left.is_some_and(|s| (19..=20).contains(&s)), "{left:?}");
    assert_eq!(k29.count("connect"), 1);

    // While paused, neither the button of the About window nor the login connects.
    app.check_for_update();
    app.login.account = "A0010000001".into();
    app.login.password = "pw".into();
    app.start_login();
    assert!(
        matches!(app.conn, crate::app::Conn::Idle)
            && app.updater.status()
                == &UpdateStatus::Failed {
                    failure: UpdateFailure::Certificate,
                    offer: None
                }
    );
    app.lang = Lang::ZhCn;
    app.about_open = true;
    let shown = texts(&ctx, &mut app);
    assert!(
        shown
            .iter()
            .any(|t| t.starts_with("检查更新（") && t.ends_with(" 秒后可重试）")),
        "the button counts down: {shown:?}"
    );
    assert!(
        shown
            .iter()
            .any(|t| t.starts_with("登录（") && t.ends_with(" 秒后可重试）")),
        "{shown:?}"
    );
    assert_eq!(k29.count("connect"), 1, "nothing connected while paused");

    // Once the pause is over, the next check connects again.
    app.login.cooldown_until_us = 0;
    app.check_for_update();
    wait_app(&mut app, "the second check", |a| {
        !matches!(a.updater.status(), UpdateStatus::Checking)
    });
    assert_eq!(k29.count("connect"), 2);
}

#[test]
fn a_certificate_failure_of_the_check_at_start_stays_quiet_until_the_first_login() {
    use kunlun_client::ClientError;

    let key = TestKey::new();
    let k29 = FakeK29::tls(Release::signed_by(&key));
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    // A CA certificate, but not the one of this server.
    std::fs::write(&ca_file, generate_ca("another CA", 2).unwrap().cert_pem).unwrap();
    let ctx = egui::Context::default();
    let cfg = AppConfig::for_test(lookup(vec![("KUNLUN_GUI_UPDATE_CHECK", "1".into())]), dir.path())
        .with_connection(ConnectionConfig::for_test(&k29.addr, &ca_file, &[]));
    let updater = Updater::new(
        Install::Unavailable(Blocker::UnknownDir),
        Some(key.trusted()),
        Some(platform()),
    )
    .with_timeouts(quick());
    let mut app = TradingApp::new(&ctx, cfg, Default::default(), None).with_updater(updater);
    app.lang = Lang::ZhCn;
    texts(&ctx, &mut app);
    wait_app(&mut app, "the check at start", |a| {
        k29.count("connect") == 1 && !matches!(a.updater.status(), UpdateStatus::Checking)
    });

    // The check failed on the certificate without a word and without pausing anything.
    assert_eq!(app.updater.status(), &UpdateStatus::Idle);
    let now = crate::model::timefmt::now_us();
    assert_eq!(app.cooldown_left_s(now), None, "no pause before a login");
    let shown = texts(&ctx, &mut app);
    assert!(
        !shown.iter().any(|t| t.starts_with("登录（")),
        "the button does not count down: {shown:?}"
    );
    assert!(app.login.error.is_none());

    // The first login fails on the certificate, says so, and only then pauses the next tries.
    app.login.account = "A0010000001".into();
    app.login.password = "pw".into();
    app.start_login();
    let deadline = Instant::now() + WAIT;
    while !(matches!(app.conn, crate::app::Conn::Idle) && app.login.error.is_some()) {
        assert!(Instant::now() < deadline, "timed out waiting for the login");
        texts(&ctx, &mut app);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        matches!(app.login.error, Some(ClientError::Tls(_))),
        "{:?}",
        app.login.error
    );
    let left = app.cooldown_left_s(crate::model::timefmt::now_us());
    assert!(left.is_some_and(|s| (19..=20).contains(&s)), "{left:?}");
    assert_eq!(k29.count("connect"), 2);
}

#[test]
fn the_check_at_start_is_skipped_while_the_ca_certificate_cannot_be_used() {
    let key = TestKey::new();
    let k29 = FakeK29::tls(Release::signed_by(&key));
    let dir = tempfile::tempdir().unwrap();
    let cfg = AppConfig::for_test(lookup(vec![("KUNLUN_GUI_UPDATE_CHECK", "1".into())]), dir.path())
        .with_connection(ConnectionConfig::for_test(&k29.addr, &dir.path().join("ca.pem"), &[]));
    let ctx = egui::Context::default();
    let updater = Updater::new(
        Install::Unavailable(Blocker::UnknownDir),
        Some(key.trusted()),
        Some(platform()),
    )
    .with_timeouts(quick());
    let mut app = TradingApp::new(&ctx, cfg, Default::default(), None).with_updater(updater);
    texts(&ctx, &mut app);
    assert_eq!(app.updater.status(), &UpdateStatus::Idle, "skipped quietly");
    // Connection settings that cannot be used skip it too, and the button says why.
    let mut cfg = AppConfig::for_test(lookup(vec![("KUNLUN_GUI_UPDATE_CHECK", "1".into())]), dir.path());
    cfg.connection.problem = Some(crate::config::ConnProblem {
        file: None,
        what: "KUNLUN_GATEWAY_ADDR".into(),
    });
    let updater = Updater::new(
        Install::Unavailable(Blocker::UnknownDir),
        Some(key.trusted()),
        Some(platform()),
    )
    .with_timeouts(quick());
    let mut app = TradingApp::new(&ctx, cfg, Default::default(), None).with_updater(updater);
    texts(&ctx, &mut app);
    assert_eq!(app.updater.status(), &UpdateStatus::Idle);
    app.check_for_update();
    assert_eq!(
        app.updater.status(),
        &UpdateStatus::Failed {
            failure: UpdateFailure::Config,
            offer: None
        }
    );
    assert_eq!(k29.count("connect"), 0);
}

#[test]
fn the_check_at_start_marks_the_settings_button_without_opening_anything() {
    let key = TestKey::new();
    let k29 = FakeK29::tls(Release::signed_by(&key));
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, k29.ca_pem.as_ref().unwrap()).unwrap();
    let cfg = AppConfig::for_test(lookup(vec![("KUNLUN_GUI_UPDATE_CHECK", "1".into())]), dir.path())
        .with_connection(ConnectionConfig::for_test(&k29.addr, &ca_file, &[]));
    assert!(cfg.update_check);
    let ctx = egui::Context::default();
    let updater = Updater::new(
        Install::Unavailable(Blocker::UnknownDir),
        Some(key.trusted()),
        Some(platform()),
    )
    .with_timeouts(quick());
    let mut app = TradingApp::new(&ctx, cfg, Default::default(), None).with_updater(updater);
    assert_eq!(app.updater.status(), &UpdateStatus::Idle);
    texts(&ctx, &mut app);
    // The first frame started the check; a fast answer may already be in.
    assert!(
        matches!(
            app.updater.status(),
            UpdateStatus::Checking | UpdateStatus::Available(_)
        ),
        "{:?}",
        app.updater.status()
    );
    wait_app(&mut app, "the check at start", |a| {
        !matches!(a.updater.status(), UpdateStatus::Checking)
    });
    assert!(matches!(app.updater.status(), UpdateStatus::Available(_)));
    assert!(app.update_available && !app.about_open);
    texts(&ctx, &mut app);
    assert_eq!(k29.count("hello"), 1, "checked once");

    // Without the setting nothing is checked at start.
    let cfg = AppConfig::for_test(lookup(Vec::new()), dir.path());
    let mut quiet = TradingApp::new(&ctx, cfg, Default::default(), None);
    texts(&ctx, &mut quiet);
    assert_eq!(quiet.updater.status(), &UpdateStatus::Idle);
}

#[test]
fn a_check_reaches_the_server_on_a_backup_port_when_the_address_cannot_be_connected_to() {
    let key = TestKey::new();
    let k29 = FakeK29::tls(Release::signed_by(&key));
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, k29.ca_pem.as_ref().unwrap()).unwrap();
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let backup: u16 = k29.addr.rsplit_once(':').unwrap().1.parse().unwrap();
    let primary = format!("127.0.0.1:{closed}");
    let cfg = AppConfig::for_test(|_| None, dir.path()).with_connection(ConnectionConfig::for_test(
        &primary,
        &ca_file,
        &[backup],
    ));
    let ctx = egui::Context::default();
    let updater = Updater::new(
        Install::Unavailable(Blocker::UnknownDir),
        Some(key.trusted()),
        Some(platform()),
    )
    .with_timeouts(quick());
    let mut app = TradingApp::new(&ctx, cfg, Default::default(), None).with_updater(updater);
    let primary_first = Endpoint::Gateway {
        addr: primary.clone(),
        trust: TrustAnchor::CaPemFile(ca_file.clone()),
        backup_ports: vec![backup],
    };
    assert_eq!(
        app.update_endpoint(),
        Some(primary_first),
        "the address of the settings first, then the backup port"
    );
    app.check_for_update();
    wait_app(&mut app, "the check", |a| {
        !matches!(a.updater.status(), UpdateStatus::Checking)
    });
    assert!(
        matches!(app.updater.status(), UpdateStatus::Available(_)),
        "{:?}",
        app.updater.status()
    );
    assert_eq!(k29.count("hello"), 1, "one connection reached the server");

    // Without backup ports the same check cannot reach it.
    let cfg =
        AppConfig::for_test(|_| None, dir.path()).with_connection(ConnectionConfig::for_test(&primary, &ca_file, &[]));
    let updater = Updater::new(
        Install::Unavailable(Blocker::UnknownDir),
        Some(key.trusted()),
        Some(platform()),
    )
    .with_timeouts(quick());
    let mut alone = TradingApp::new(&ctx, cfg, Default::default(), None).with_updater(updater);
    alone.check_for_update();
    wait_app(&mut alone, "the check without backup ports", |a| {
        !matches!(a.updater.status(), UpdateStatus::Checking)
    });
    assert!(
        matches!(alone.updater.status(), UpdateStatus::Failed { .. }),
        "{:?}",
        alone.updater.status()
    );
    assert_eq!(k29.count("hello"), 1);
}

#[test]
fn the_hello_names_this_app() {
    let updater = Updater::new(Install::Unavailable(Blocker::UnknownDir), None, Some(PLATFORM_WINDOWS));
    let hello = updater.hello(Lang::ZhCn).unwrap();
    assert_eq!(
        (hello.app.as_str(), hello.platform.as_str(), hello.target.as_str()),
        (TRADING_APP_NAME, PLATFORM_WINDOWS, TARGET)
    );
    assert_eq!(hello.version, current_version());
    assert_eq!(hello.lang.as_deref(), Some("zh-CN"));
    assert_eq!(hello.build.as_deref(), Some(crate::build_info::COMMIT));
    hello.validate().unwrap();
    assert_eq!(
        update_platform(),
        if cfg!(windows) {
            Some("windows")
        } else if cfg!(target_os = "macos") {
            Some("macos")
        } else {
            None
        }
    );
}
