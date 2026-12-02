//! kunlun-system's client-update listener (K29) over real TCP, with a release root of signed and
//! unsigned version directories in a temporary directory:
//!
//! - the catalog: incomplete copies (a missing or short file), `YANKED`, names that are not strict
//!   versions, path traversal and protected paths in a manifest, another app, another version,
//!   unsigned directories while signatures are required, target filtering, no downgrade, a
//!   missing root, rescans picking up and dropping versions, cached checks;
//! - the requests: the raw manifest and signature, files from the start and from a resume
//!   offset, empty files, bad offsets, unknown versions, paths and operations, a file changed
//!   after the scan, heartbeats;
//! - the limits: one file at a time per connection, `max_downloads`, `max_bytes_per_sec`;
//! - the connection: relay headers from allowed and other peers, a non-hello first frame,
//!   invalid hellos, a second hello, the idle timeout;
//! - the administration interface: `/admin/client-update`, its rescan, `/ready`, `/metrics`.

mod common;

use std::collections::VecDeque;
use std::io::Cursor;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use bytes::BytesMut;
use common::{free_addr, http_get, http_post, WAIT};
use kunlun_common::client_update::{
    trusted_comment, AppVersion, ManifestFile, ReleaseNotes, UpdateManifest, MANIFEST_FILE, MANIFEST_FORMAT,
    SIGNATURE_FILE, TRADING_APP_NAME,
};
use kunlun_common::wire::client::Heartbeat;
use kunlun_common::wire::relay::RelayHeader;
use kunlun_common::wire::update::{
    Hello, HelloResult, ManifestReply, ResponseAssembler, UpdateCall, UpdateClientCodec, UpdateDownstream, UpdateError,
    UpdateHello, UpdateReply, UpdateRequest, UpdateUpstream, MAX_DATA_CHUNK,
};
use kunlun_system::bootstrap::{self, SystemHandle};
use kunlun_system::config::{ClientUpdateConfig, SystemConfig};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_util::codec::{Decoder, Encoder};

const WINDOWS_TARGET: &str = "x86_64-pc-windows-msvc";
const MAC_TARGETS: [&str; 2] = ["aarch64-apple-darwin", "x86_64-apple-darwin"];

// ---------------------------------------------------------------- releases on disk

/// A signing key pair (unencrypted, test only).
struct Key {
    pk: minisign::PublicKey,
    sk: minisign::SecretKey,
}

fn key() -> Key {
    let minisign::KeyPair { pk, sk } = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    Key { pk, sk }
}

/// Signs `dir`'s manifest the way `kunlun-secret sign-update` does (an invalid manifest too, so
/// the catalog's own checks are what refuses it).
fn sign(dir: &Path, key: &Key) {
    let bytes = std::fs::read(dir.join(MANIFEST_FILE)).unwrap();
    let manifest: UpdateManifest = serde_json::from_slice(&bytes).unwrap();
    let sig = minisign::sign(
        Some(&key.pk),
        &key.sk,
        Cursor::new(&bytes),
        Some(&trusted_comment(&manifest)),
        Some("signature from a test key"),
    )
    .unwrap();
    std::fs::write(dir.join(SIGNATURE_FILE), sig.into_string()).unwrap();
}

/// Bytes of the App executable of a release: more than two data frames.
fn exe(version: &str) -> Vec<u8> {
    let mut v: Vec<u8> = (0..150_000u32).map(|i| (i % 251) as u8).collect();
    v[..version.len()].copy_from_slice(version.as_bytes());
    v
}

fn file_entry(path: &str, content: &[u8]) -> ManifestFile {
    ManifestFile {
        path: path.into(),
        size: content.len() as u64,
        sha256: hex::encode(Sha256::digest(content)),
        exec: path == "kunlun-trading-app.exe",
    }
}

/// Writes a complete release of `version` for `platform` into `dir` (any name) with the package
/// files and `extra`, lets `edit` change the manifest, and writes the manifest.
fn write_release_in(
    dir: &Path,
    platform: &str,
    version: &str,
    extra: &[(&str, Vec<u8>)],
    edit: impl FnOnce(&mut UpdateManifest),
) -> PathBuf {
    let mut files: Vec<(String, Vec<u8>)> = vec![
        ("kunlun-trading-app.exe".into(), exe(version)),
        (".env.example".into(), b"KUNLUN_GUI_LANG=\n".to_vec()),
        (
            "docs/README.md".into(),
            format!("# kunlun-trading-app {version}\n").into_bytes(),
        ),
        ("empty.txt".into(), Vec::new()),
    ];
    files.extend(extra.iter().map(|(p, c)| (p.to_string(), c.clone())));
    for (path, content) in &files {
        let target = dir.join(path);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, content).unwrap();
    }
    let mut entries: Vec<ManifestFile> = files.iter().map(|(p, c)| file_entry(p, c)).collect();
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    let targets = if platform == "macos" {
        MAC_TARGETS.iter().map(|t| t.to_string()).collect()
    } else {
        vec![WINDOWS_TARGET.to_string()]
    };
    let mut manifest = UpdateManifest {
        format: MANIFEST_FORMAT,
        app: TRADING_APP_NAME.into(),
        version: version.parse().unwrap(),
        platform: platform.into(),
        targets,
        published_at: "2026-11-20T08:00:00Z".into(),
        commit: "1a2b3c4".into(),
        entry: "kunlun-trading-app.exe".into(),
        env_template: ".env.example".into(),
        notes: Some(ReleaseNotes {
            en: Some(format!("Release {version}")),
            zh_cn: Some(format!("版本 {version}")),
        }),
        files: entries,
        build: None,
    };
    edit(&mut manifest);
    std::fs::write(dir.join(MANIFEST_FILE), serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
    dir.to_path_buf()
}

/// A release in `<root>/<platform>/<version>/`, signed with `key` when given.
fn release(root: &Path, platform: &str, version: &str, key: Option<&Key>) -> PathBuf {
    let dir = write_release_in(&root.join(platform).join(version), platform, version, &[], |_| {});
    if let Some(k) = key {
        sign(&dir, k);
    }
    dir
}

fn v(s: &str) -> AppVersion {
    s.parse().unwrap()
}

// ---------------------------------------------------------------- kunlun-system

/// kunlun-system with only the client-update listener (on `root`) and the administration
/// interface, on free ports.
fn update_cfg(dir: &Path, root: &Path, tweak: impl FnOnce(&mut ClientUpdateConfig)) -> SystemConfig {
    let mut cfg = SystemConfig::default();
    cfg.system.bind = free_addr();
    cfg.system.data_dir = dir.join("system");
    cfg.system.schedule_check_interval_ms = 200;
    cfg.launcher.enabled = false;
    cfg.order_heartbeat.enabled = false;
    cfg.admin_http.enabled = true;
    cfg.admin_http.bind = "127.0.0.1:0".into();
    let cu = &mut cfg.client_update;
    cu.enabled = true;
    cu.bind = "127.0.0.1:0".into();
    cu.root = root.to_path_buf();
    cu.rescan_ms = 0;
    cu.max_bytes_per_sec = 0;
    tweak(cu);
    cfg.validate().unwrap();
    cfg
}

async fn start(cfg: SystemConfig) -> SystemHandle {
    bootstrap::start(cfg).await.unwrap()
}

async fn admin_view(sys: &SystemHandle) -> Value {
    let (code, body) = http_get(sys.admin_addr.unwrap(), "/admin/client-update").await;
    assert_eq!(code, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

async fn rescan(sys: &SystemHandle) -> Value {
    let (code, body) = http_post(sys.admin_addr.unwrap(), "/admin/client-update/rescan", &json!({})).await;
    assert_eq!(code, 200, "{body}");
    body
}

fn platform<'a>(view: &'a Value, name: &str) -> &'a Value {
    view["platforms"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["platform"] == name)
        .unwrap_or_else(|| panic!("no {name} in {view}"))
}

fn versions(p: &Value) -> Vec<String> {
    p["versions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["version"].as_str().unwrap().to_string())
        .collect()
}

fn skip_reason(p: &Value, dir: &str) -> String {
    p["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["dir"] == dir)
        .map(|k| k["reason"].as_str().unwrap().to_string())
        .unwrap_or_else(|| panic!("{dir} is not skipped: {p}"))
}

// ---------------------------------------------------------------- update client

/// The update protocol from a loopback address (no relay header unless asked for).
struct Client {
    s: TcpStream,
    buf: BytesMut,
    next: u32,
    asm: ResponseAssembler,
    stash: VecDeque<UpdateDownstream>,
}

/// A file as it arrived: its bytes and the number of data frames.
#[derive(Debug)]
struct Received {
    data: Vec<u8>,
    frames: usize,
}

impl Client {
    async fn connect(addr: SocketAddr) -> Self {
        Self::over(TcpStream::connect(addr).await.unwrap())
    }

    fn over(s: TcpStream) -> Self {
        Self {
            s,
            buf: BytesMut::new(),
            next: 1,
            asm: ResponseAssembler::default(),
            stash: VecDeque::new(),
        }
    }

    async fn send(&mut self, msg: &UpdateUpstream) {
        let mut out = BytesMut::new();
        UpdateClientCodec.encode(msg, &mut out).unwrap();
        self.s.write_all(&out).await.unwrap();
    }

    async fn recv(&mut self) -> Option<UpdateDownstream> {
        loop {
            if let Some(m) = UpdateClientCodec.decode(&mut self.buf).unwrap() {
                return Some(m);
            }
            let n = tokio::time::timeout(WAIT, self.s.read_buf(&mut self.buf))
                .await
                .expect("a frame in time")
                .unwrap_or(0);
            if n == 0 {
                return None;
            }
        }
    }

    async fn hello_with(&mut self, hello: &Hello) -> UpdateReply<HelloResult> {
        self.send(&UpdateUpstream::Hello(UpdateHello {
            json: hello.encode().unwrap().into(),
        }))
        .await;
        match self.recv().await.expect("an answer to the hello") {
            UpdateDownstream::HelloResponse(r) => {
                let reply = UpdateReply::<HelloResult>::decode(&r.json).unwrap();
                assert_eq!(r.status, reply.status());
                reply
            }
            other => panic!("expected a hello response, got {other:?}"),
        }
    }

    async fn hello(&mut self, platform: &str, target: &str, version: &str) -> HelloResult {
        let reply = self
            .hello_with(&Hello::new(TRADING_APP_NAME, platform, target, v(version)))
            .await;
        reply
            .into_result()
            .unwrap_or_else(|e| panic!("the hello was refused: {e}"))
    }

    async fn request(&mut self, call: &UpdateCall) -> u32 {
        let id = self.next;
        self.next += 1;
        self.send(&UpdateUpstream::Request(UpdateRequest::new(id, call.encode().unwrap())))
            .await;
        id
    }

    /// The JSON answer to `id`; frames of other requests wait in the stash.
    async fn answer(&mut self, id: u32) -> UpdateReply<Value> {
        loop {
            match self.recv().await.expect("the connection closed before the answer") {
                UpdateDownstream::Response(f) if f.request_id == id => {
                    if let Some(done) = self.asm.push(f).unwrap() {
                        let reply = UpdateReply::<Value>::decode(&done.json).unwrap();
                        assert_eq!(done.status, reply.status());
                        return reply;
                    }
                }
                other => self.stash.push_back(other),
            }
        }
    }

    async fn manifest(&mut self, version: &str) -> Result<ManifestReply, UpdateError> {
        let id = self.request(&UpdateCall::Manifest { version: v(version) }).await;
        self.answer(id)
            .await
            .into_result()
            .map(|v| serde_json::from_value(v).unwrap())
    }

    /// Collects the frames of the `file` request `id` that started at `offset`.
    async fn collect(&mut self, id: u32, offset: u64) -> Result<Received, UpdateError> {
        let mut data = Vec::new();
        let mut frames = 0;
        loop {
            let next = match self.stash.pop_front() {
                Some(m) => m,
                None => self
                    .recv()
                    .await
                    .expect("the connection closed while a file was streaming"),
            };
            match next {
                UpdateDownstream::Data(d) if d.request_id == id => {
                    assert_eq!(
                        d.offset,
                        offset + data.len() as u64,
                        "pieces arrive in order without gaps"
                    );
                    assert!(d.data.len() <= MAX_DATA_CHUNK);
                    data.extend_from_slice(&d.data);
                    frames += 1;
                    if d.is_last {
                        return Ok(Received { data, frames });
                    }
                }
                UpdateDownstream::Response(f) if f.request_id == id => {
                    if let Some(done) = self.asm.push(f).unwrap() {
                        return Err(UpdateReply::<Value>::decode(&done.json)
                            .unwrap()
                            .into_result()
                            .unwrap_err());
                    }
                }
                other => panic!("unexpected frame while streaming {id}: {other:?}"),
            }
        }
    }

    async fn file(&mut self, version: &str, path: &str, offset: u64) -> Result<Received, UpdateError> {
        let id = self
            .request(&UpdateCall::File {
                version: v(version),
                path: path.into(),
                offset,
            })
            .await;
        self.collect(id, offset).await
    }

    async fn closed(&mut self) -> bool {
        loop {
            match tokio::time::timeout(WAIT, self.s.read_buf(&mut self.buf)).await {
                Err(_) => return false,
                Ok(Ok(0)) | Ok(Err(_)) => return true,
                Ok(Ok(_)) => {}
            }
        }
    }
}

fn reason(e: &UpdateError) -> (u32, &str) {
    (e.code, e.reason.as_deref().unwrap_or(""))
}

// ---------------------------------------------------------------- tests

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_catalog_offers_complete_signed_releases_only() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("updates");
    let k = key();
    release(&root, "windows", "0.0.1", Some(&k));
    release(&root, "windows", "0.0.2", Some(&k));
    // An incomplete copy: a listed file is missing.
    let d = release(&root, "windows", "0.0.3", Some(&k));
    std::fs::remove_file(d.join("docs/README.md")).unwrap();
    // Another incomplete copy: the executable is short.
    let d = release(&root, "windows", "0.0.4", Some(&k));
    std::fs::write(d.join("kunlun-trading-app.exe"), b"MZ").unwrap();
    // Withdrawn.
    let d = release(&root, "windows", "0.0.5", Some(&k));
    std::fs::write(d.join("YANKED"), b"").unwrap();
    // Not signed.
    release(&root, "windows", "0.0.6", None);
    // A manifest leading out of the directory, one listing a protected path.
    let d = write_release_in(&root.join("windows/0.0.7"), "windows", "0.0.7", &[], |m| {
        m.files.push(file_entry("../outside.txt", b"x"))
    });
    sign(&d, &k);
    let d = write_release_in(
        &root.join("windows/0.0.13"),
        "windows",
        "0.0.13",
        &[(".env", b"KUNLUN_GATEWAY=evil\n".to_vec())],
        |_| {},
    );
    sign(&d, &k);
    // Built for another target only.
    let d = write_release_in(&root.join("windows/0.0.8"), "windows", "0.0.8", &[], |m| {
        m.targets = vec!["aarch64-pc-windows-msvc".into()]
    });
    sign(&d, &k);
    // Names that are not versions, whatever they hold.
    for name in [".incoming-0.0.9", "0.0.10-rc1", "old"] {
        let d = write_release_in(&root.join("windows").join(name), "windows", "0.0.9", &[], |_| {});
        sign(&d, &k);
    }
    std::fs::write(root.join("windows/README.txt"), b"not a directory").unwrap();
    // Another application, another version than the directory says.
    let d = write_release_in(&root.join("windows/0.0.11"), "windows", "0.0.11", &[], |m| {
        m.app = "kunlun-manager-app".into()
    });
    sign(&d, &k);
    let d = write_release_in(&root.join("windows/0.0.12"), "windows", "0.0.2", &[], |_| {});
    sign(&d, &k);
    // A signature copied from another release.
    let d = release(&root, "windows", "0.0.14", None);
    std::fs::copy(root.join("windows/0.0.2").join(SIGNATURE_FILE), d.join(SIGNATURE_FILE)).unwrap();
    // macOS releases are universal.
    release(&root, "macos", "0.0.2", Some(&k));

    let sys = start(update_cfg(dir.path(), &root, |_| {})).await;
    let addr = sys.client_update_addr.unwrap();

    let mut c = Client::connect(addr).await;
    let r = c.hello("windows", WINDOWS_TARGET, "0.0.1").await;
    let latest = r.latest.clone().expect("a release");
    assert_eq!(
        (latest.version, r.current, r.update_available),
        (v("0.0.2"), v("0.0.1"), true),
        "0.0.8 is for another target"
    );
    assert_eq!(
        (latest.files, latest.signed, latest.published_at.as_str()),
        (4, true, "2026-11-20T08:00:00Z")
    );
    assert_eq!(
        latest.total_bytes,
        150_000 + 17 + "# kunlun-trading-app 0.0.2\n".len() as u64
    );
    assert_eq!(latest.notes.unwrap().zh_cn.as_deref(), Some("版本 0.0.2"));
    let raw = std::fs::read(root.join("windows/0.0.2").join(MANIFEST_FILE)).unwrap();
    assert_eq!(latest.manifest_sha256, hex::encode(Sha256::digest(&raw)));
    assert!(r.server_time_ms > 1_700_000_000_000);

    // The target picks the release; nothing older than the running version is offered.
    let mut c = Client::connect(addr).await;
    let arm = c.hello("windows", "aarch64-pc-windows-msvc", "0.0.1").await;
    assert_eq!(
        (arm.latest.map(|l| l.version), arm.update_available),
        (Some(v("0.0.8")), true)
    );
    let mut c = Client::connect(addr).await;
    let same = c.hello("windows", WINDOWS_TARGET, "0.0.2").await;
    assert_eq!(
        (same.latest.map(|l| l.version), same.update_available),
        (Some(v("0.0.2")), false)
    );
    let mut c = Client::connect(addr).await;
    let newer = c.hello("windows", WINDOWS_TARGET, "0.0.9").await;
    assert_eq!(
        (newer.latest.map(|l| l.version), newer.update_available),
        (Some(v("0.0.2")), false),
        "never a downgrade"
    );
    for target in MAC_TARGETS {
        let mut c = Client::connect(addr).await;
        let mac = c.hello("macos", target, "0.0.1").await;
        assert_eq!(
            (mac.latest.map(|l| l.version), mac.update_available),
            (Some(v("0.0.2")), true),
            "{target}"
        );
    }
    let mut c = Client::connect(addr).await;
    let linux = c.hello("linux", "x86_64-unknown-linux-gnu", "0.0.1").await;
    assert!(
        linux.latest.is_none() && !linux.update_available,
        "a platform without releases"
    );

    // Every skipped directory and its reason.
    let view = admin_view(&sys).await;
    assert_eq!(
        (view["enabled"].clone(), view["root_state"].clone()),
        (json!(true), json!("ok"))
    );
    let win = platform(&view, "windows");
    assert_eq!(versions(win), ["0.0.8", "0.0.2", "0.0.1"]);
    assert_eq!(win["latest"], "0.0.8");
    assert!(skip_reason(win, "0.0.3").contains("docs/README.md is missing"));
    assert!(skip_reason(win, "0.0.4").contains("kunlun-trading-app.exe has 2 bytes"));
    assert_eq!(skip_reason(win, "0.0.5"), "yanked");
    assert!(skip_reason(win, "0.0.6").contains("not signed"));
    assert!(skip_reason(win, "0.0.7").contains("../outside.txt"));
    assert!(skip_reason(win, "0.0.13").contains("protected path"));
    assert!(skip_reason(win, "0.0.11").contains("kunlun-manager-app"));
    assert!(
        skip_reason(win, "0.0.12").contains("windows/0.0.2"),
        "{}",
        skip_reason(win, "0.0.12")
    );
    assert!(
        skip_reason(win, "0.0.14").contains("signature is for"),
        "{}",
        skip_reason(win, "0.0.14")
    );
    assert_eq!(win["skipped"].as_array().unwrap().len(), 9);
    assert_eq!(win["ignored"], json!([".incoming-0.0.9", "0.0.10-rc1", "old"]));
    assert_eq!(versions(platform(&view, "macos")), ["0.0.2"]);
    assert_eq!(platform(&view, "macos")["versions"][0]["targets"], json!(MAC_TARGETS));
    assert_eq!(view["settings"]["require_signature"], true);

    let (_, ready) = http_get(sys.admin_addr.unwrap(), "/ready").await;
    let ready: Value = serde_json::from_str(&ready).unwrap();
    assert_eq!(
        ready["client_update"],
        json!({"enabled": true, "addr": addr.to_string(), "latest": {"windows": "0.0.8", "macos": "0.0.2"}})
    );
    assert_eq!(ready["ready"], true);
    let (_, metrics) = http_get(sys.admin_addr.unwrap(), "/metrics").await;
    assert!(
        metrics.contains("system_client_update_hellos_total{result=\"ok\"} 7"),
        "{metrics}"
    );
    assert!(
        metrics.contains("system_client_update_connections_total{result=\"accepted\"} 7"),
        "{metrics}"
    );
    assert!(metrics.contains("system_client_update_active_downloads 0"), "{metrics}");
    sys.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unsigned_releases_are_served_only_when_signatures_are_not_required() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("updates");
    let k = key();
    release(&root, "windows", "0.0.1", None);
    release(&root, "windows", "0.0.2", Some(&k));
    let sys = start(update_cfg(dir.path(), &root, |c| c.require_signature = false)).await;
    let addr = sys.client_update_addr.unwrap();
    let mut c = Client::connect(addr).await;
    let r = c.hello("windows", WINDOWS_TARGET, "0.0.0").await;
    assert_eq!(
        r.latest.as_ref().map(|l| (l.version, l.signed)),
        Some((v("0.0.2"), true))
    );
    assert_eq!(
        c.manifest("0.0.1").await.unwrap().signature,
        None,
        "no signature file, no signature"
    );
    let signed = c.manifest("0.0.2").await.unwrap();
    assert_eq!(
        signed.signature.as_deref(),
        Some(
            std::fs::read_to_string(root.join("windows/0.0.2").join(SIGNATURE_FILE))
                .unwrap()
                .as_str()
        )
    );
    // A signature file that does not name its release is refused even here.
    std::fs::write(root.join("windows/0.0.2").join(SIGNATURE_FILE), b"garbage").unwrap();
    let view = rescan(&sys).await;
    let win = platform(&view, "windows");
    assert_eq!(versions(win), ["0.0.1"]);
    assert_eq!(win["versions"][0]["signed"], false);
    assert!(skip_reason(win, "0.0.2").contains("minisig"));
    sys.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manifests_and_files_are_served_exactly() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("updates");
    let k = key();
    let d = release(&root, "windows", "0.0.2", Some(&k));
    let sys = start(update_cfg(dir.path(), &root, |_| {})).await;
    let mut c = Client::connect(sys.client_update_addr.unwrap()).await;
    c.hello("windows", WINDOWS_TARGET, "0.0.1").await;

    // The manifest and the signature byte for byte.
    let m = c.manifest("0.0.2").await.unwrap();
    assert_eq!(
        m.manifest.as_bytes(),
        std::fs::read(d.join(MANIFEST_FILE)).unwrap().as_slice()
    );
    assert_eq!(
        m.signature.unwrap().as_bytes(),
        std::fs::read(d.join(SIGNATURE_FILE)).unwrap().as_slice()
    );

    // A whole file in order, a resumed one, an empty one, one asked for at its end.
    let exe_bytes = std::fs::read(d.join("kunlun-trading-app.exe")).unwrap();
    let whole = c.file("0.0.2", "kunlun-trading-app.exe", 0).await.unwrap();
    assert_eq!(whole.data, exe_bytes);
    assert_eq!(whole.frames, exe_bytes.len().div_ceil(MAX_DATA_CHUNK));
    let resumed = c.file("0.0.2", "kunlun-trading-app.exe", 70_000).await.unwrap();
    assert_eq!(resumed.data, exe_bytes[70_000..]);
    let empty = c.file("0.0.2", "empty.txt", 0).await.unwrap();
    assert_eq!((empty.data.len(), empty.frames), (0, 1), "one empty last piece");
    let at_end = c
        .file("0.0.2", "kunlun-trading-app.exe", exe_bytes.len() as u64)
        .await
        .unwrap();
    assert_eq!((at_end.data.len(), at_end.frames), (0, 1));
    assert_eq!(
        c.file("0.0.2", "docs/README.md", 0).await.unwrap().data,
        b"# kunlun-trading-app 0.0.2\n"
    );

    // Refusals.
    let e = c
        .file("0.0.2", "kunlun-trading-app.exe", exe_bytes.len() as u64 + 1)
        .await
        .unwrap_err();
    assert_eq!(reason(&e), (4005, "bad_offset"));
    for path in [
        MANIFEST_FILE,
        SIGNATURE_FILE,
        "../updates/windows/0.0.2/empty.txt",
        "docs",
        "Kunlun-Trading-App.exe",
        "docs\\README.md",
        "/etc/passwd",
    ] {
        assert_eq!(
            reason(&c.file("0.0.2", path, 0).await.unwrap_err()),
            (4005, "unknown_path"),
            "{path}"
        );
    }
    assert_eq!(
        reason(&c.file("0.0.3", "kunlun-trading-app.exe", 0).await.unwrap_err()),
        (4005, "unknown_version")
    );
    assert_eq!(
        reason(&c.manifest("0.0.1").await.unwrap_err()),
        (4005, "unknown_version")
    );
    let id = c.next;
    c.next += 1;
    c.send(&UpdateUpstream::Request(UpdateRequest::new(
        id,
        &br#"{"op":"delete","version":"0.0.2"}"#[..],
    )))
    .await;
    assert_eq!(
        reason(&c.answer(id).await.into_result().unwrap_err()),
        (4004, "unknown_op")
    );
    c.send(&UpdateUpstream::Request(UpdateRequest::new(
        id + 1,
        &br#"{"op":"file","version":"0.0.2"}"#[..],
    )))
    .await;
    assert_eq!(c.answer(id + 1).await.into_result().unwrap_err().code, 4005);
    c.next += 1;
    c.send(&UpdateUpstream::Heartbeat(Heartbeat { ts_ms: 1 })).await;
    assert!(matches!(c.recv().await, Some(UpdateDownstream::Heartbeat(h)) if h.ts_ms > 1_700_000_000_000));

    // A file changed after the scan is not served, and the next hello no longer offers it.
    std::fs::write(d.join("docs/README.md"), b"# kunlun-trading-app 9.9.9\n").unwrap();
    let f = std::fs::File::options()
        .write(true)
        .open(d.join("docs/README.md"))
        .unwrap();
    f.set_modified(SystemTime::now() + Duration::from_secs(10)).unwrap();
    drop(f);
    assert_eq!(
        reason(&c.file("0.0.2", "docs/README.md", 0).await.unwrap_err()),
        (9000, "file_changed")
    );
    let mut c2 = Client::connect(sys.client_update_addr.unwrap()).await;
    assert!(c2.hello("windows", WINDOWS_TARGET, "0.0.1").await.latest.is_none());
    let view = admin_view(&sys).await;
    assert!(skip_reason(platform(&view, "windows"), "0.0.2").contains("docs/README.md does not match its SHA-256"));

    let (_, metrics) = http_get(sys.admin_addr.unwrap(), "/metrics").await;
    assert!(
        metrics.contains("system_client_update_downloads_total{platform=\"windows\",result=\"ok\"} 5"),
        "{metrics}"
    );
    assert!(
        metrics.contains("system_client_update_downloads_total{platform=\"windows\",result=\"invalid\"} 9"),
        "{metrics}"
    );
    assert!(
        metrics.contains("system_client_update_downloads_total{platform=\"windows\",result=\"error\"} 1"),
        "{metrics}"
    );
    let bytes = (exe_bytes.len() + exe_bytes.len() - 70_000 + 27) as u64;
    assert!(
        metrics.contains(&format!("system_client_update_bytes_total {bytes}")),
        "{metrics}"
    );
    sys.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn downloads_are_limited_and_paced() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("updates");
    let k = key();
    let big: Vec<u8> = (0..384 * 1024u32).map(|i| (i % 253) as u8).collect();
    let d = write_release_in(
        &root.join("windows/0.0.2"),
        "windows",
        "0.0.2",
        &[("big.bin", big.clone())],
        |_| {},
    );
    sign(&d, &k);
    let rate = 256 * 1024;
    let sys = start(update_cfg(dir.path(), &root, |c| {
        c.max_downloads = 1;
        c.max_bytes_per_sec = rate;
    }))
    .await;
    let addr = sys.client_update_addr.unwrap();
    let mut a = Client::connect(addr).await;
    a.hello("windows", WINDOWS_TARGET, "0.0.1").await;
    let mut b = Client::connect(addr).await;
    b.hello("windows", WINDOWS_TARGET, "0.0.1").await;

    let started = Instant::now();
    let first = a
        .request(&UpdateCall::File {
            version: v("0.0.2"),
            path: "big.bin".into(),
            offset: 0,
        })
        .await;
    // The first piece shows the stream holds the only slot.
    let piece = match a.recv().await.unwrap() {
        UpdateDownstream::Data(d) if d.request_id == first => d,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        (piece.offset, piece.data.len()),
        (0, 32 * 1024),
        "an eighth of a second's worth per piece"
    );
    // One file at a time on a connection; one download slot over all connections.
    let second = a
        .request(&UpdateCall::File {
            version: v("0.0.2"),
            path: "empty.txt".into(),
            offset: 0,
        })
        .await;
    let e = a.answer(second).await.into_result().unwrap_err();
    assert_eq!(reason(&e), (6001, "file_in_flight"));
    assert!(e.retriable);
    let e = b.file("0.0.2", "empty.txt", 0).await.unwrap_err();
    assert_eq!(reason(&e), (6001, "downloads_busy"));
    assert_eq!(e.retry_after_ms, Some(5_000));
    let view = admin_view(&sys).await;
    assert_eq!(
        (view["active_downloads"].clone(), view["connections"].clone()),
        (json!(1), json!(2))
    );

    // The rest of the file at about the configured rate.
    a.stash.push_front(UpdateDownstream::Data(piece));
    let rest = a.collect(first, 0).await.unwrap();
    let took = started.elapsed();
    assert_eq!(rest.data, big);
    let floor = Duration::from_secs_f64((big.len() - 32 * 1024) as f64 / rate as f64 * 0.9);
    assert!(took >= floor, "{took:?} is faster than {rate} bytes per second");
    assert!(took < Duration::from_secs(10), "{took:?}");
    // The slot is free again as soon as the last piece arrived.
    assert_eq!(b.file("0.0.2", "empty.txt", 0).await.unwrap().frames, 1);
    assert_eq!(
        a.file("0.0.2", "docs/README.md", 0).await.unwrap().data,
        b"# kunlun-trading-app 0.0.2\n"
    );
    sys.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rescans_follow_the_root() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("updates");
    let k = key();
    // The root does not exist yet: the system starts, nothing is offered.
    let sys = start(update_cfg(dir.path(), &root, |c| c.rescan_ms = 600_000)).await;
    let addr = sys.client_update_addr.unwrap();
    let mut c = Client::connect(addr).await;
    let r = c.hello("windows", WINDOWS_TARGET, "0.0.1").await;
    assert!(r.latest.is_none() && !r.update_available);
    assert_eq!(admin_view(&sys).await["root_state"], "missing");

    // A release placed later is offered after a rescan (rescan_ms is long here).
    release(&root, "windows", "0.0.2", Some(&k));
    let mut c = Client::connect(addr).await;
    assert!(
        c.hello("windows", WINDOWS_TARGET, "0.0.1").await.latest.is_none(),
        "not rescanned yet"
    );
    let view = rescan(&sys).await;
    assert_eq!(
        (view["root_state"].clone(), versions(platform(&view, "windows"))),
        (json!("ok"), vec!["0.0.2".to_string()])
    );
    let mut c = Client::connect(addr).await;
    assert_eq!(
        c.hello("windows", WINDOWS_TARGET, "0.0.1")
            .await
            .latest
            .map(|l| l.version),
        Some(v("0.0.2"))
    );

    // Copied under a temporary name and renamed when complete.
    let incoming = root.join("windows/.incoming-0.0.3");
    write_release_in(&incoming, "windows", "0.0.3", &[], |_| {});
    sign(&incoming, &k);
    assert_eq!(
        platform(&rescan(&sys).await, "windows")["ignored"],
        json!([".incoming-0.0.3"])
    );
    std::fs::rename(&incoming, root.join("windows/0.0.3")).unwrap();
    assert_eq!(versions(platform(&rescan(&sys).await, "windows")), ["0.0.3", "0.0.2"]);

    // An unchanged version is not checked again: a changed byte that keeps size and time goes
    // unnoticed by the catalog (the App's SHA-256 check catches it).
    let readme = root.join("windows/0.0.2/docs/README.md");
    let before = std::fs::metadata(&readme).unwrap().modified().unwrap();
    std::fs::write(&readme, b"# kunlun-trading-app 0.0.X\n").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&readme)
        .unwrap()
        .set_modified(before)
        .unwrap();
    assert_eq!(
        versions(platform(&rescan(&sys).await, "windows")),
        ["0.0.3", "0.0.2"],
        "the cached check is reused"
    );
    std::fs::File::options()
        .write(true)
        .open(&readme)
        .unwrap()
        .set_modified(before + Duration::from_secs(5))
        .unwrap();
    let view = rescan(&sys).await;
    assert_eq!(
        versions(platform(&view, "windows")),
        ["0.0.3"],
        "a new time checks it again"
    );

    // Yanking withdraws a version; the newest one left is offered again.
    std::fs::write(root.join("windows/0.0.3/YANKED"), b"").unwrap();
    let view = rescan(&sys).await;
    assert_eq!(skip_reason(platform(&view, "windows"), "0.0.3"), "yanked");
    let mut c = Client::connect(addr).await;
    assert!(c.hello("windows", WINDOWS_TARGET, "0.0.1").await.latest.is_none());
    std::fs::remove_file(root.join("windows/0.0.3/YANKED")).unwrap();
    assert_eq!(versions(platform(&rescan(&sys).await, "windows")), ["0.0.3"]);

    // With rescan_ms = 0 every hello rescans: a separate system on the same root.
    let sys2 = start(update_cfg(&dir.path().join("second"), &root, |c| c.rescan_ms = 0)).await;
    let mut c = Client::connect(sys2.client_update_addr.unwrap()).await;
    assert_eq!(
        c.hello("windows", WINDOWS_TARGET, "0.0.1")
            .await
            .latest
            .map(|l| l.version),
        Some(v("0.0.3"))
    );
    release(&root, "windows", "0.0.4", Some(&k));
    let mut c = Client::connect(sys2.client_update_addr.unwrap()).await;
    assert_eq!(
        c.hello("windows", WINDOWS_TARGET, "0.0.1")
            .await
            .latest
            .map(|l| l.version),
        Some(v("0.0.4"))
    );
    sys2.shutdown().await;
    sys.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn connections_follow_the_handshake_rules() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("updates");
    release(&root, "windows", "0.0.2", Some(&key()));
    let sys = start(update_cfg(dir.path(), &root, |c| c.idle_timeout_ms = 400)).await;
    let addr = sys.client_update_addr.unwrap();

    // Relayed by an allowed peer (loopback is in allowed_peers): the header names the App.
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(&RelayHeader::new("203.0.113.5:40000".parse().unwrap(), 1).encode())
        .await
        .unwrap();
    let mut relayed = Client::over(s);
    assert_eq!(
        relayed
            .hello("windows", WINDOWS_TARGET, "0.0.1")
            .await
            .latest
            .map(|l| l.version),
        Some(v("0.0.2"))
    );
    // A second hello ends the connection.
    relayed
        .send(&UpdateUpstream::Hello(UpdateHello {
            json: Hello::new(TRADING_APP_NAME, "windows", WINDOWS_TARGET, v("0.0.1"))
                .encode()
                .unwrap()
                .into(),
        }))
        .await;
    assert!(relayed.closed().await);

    // A first frame that is not a hello, a hello of another protocol version or application.
    let mut c = Client::connect(addr).await;
    c.send(&UpdateUpstream::Heartbeat(Heartbeat { ts_ms: 1 })).await;
    match c.recv().await {
        Some(UpdateDownstream::HelloResponse(r)) => assert_eq!(r.status, 4004),
        other => panic!("{other:?}"),
    }
    assert!(c.closed().await);
    let mut c = Client::connect(addr).await;
    c.send(&UpdateUpstream::Hello(UpdateHello {
        json: br#"{"protocol_version":2,"app":"kunlun-trading-app"}"#[..].into(),
    }))
    .await;
    let e = match c.recv().await {
        Some(UpdateDownstream::HelloResponse(r)) => UpdateReply::<HelloResult>::decode(&r.json)
            .unwrap()
            .into_result()
            .unwrap_err(),
        other => panic!("{other:?}"),
    };
    assert_eq!(reason(&e), (4005, "unsupported_protocol"));
    assert!(c.closed().await);
    let mut c = Client::connect(addr).await;
    let e = c
        .hello_with(&Hello::new("kunlun-manager-app", "windows", WINDOWS_TARGET, v("0.0.1")))
        .await
        .into_result()
        .unwrap_err();
    assert_eq!(reason(&e), (4005, "unknown_app"));
    let mut c = Client::connect(addr).await;
    let mut bad = Hello::new(TRADING_APP_NAME, "windows", WINDOWS_TARGET, v("0.0.1"));
    bad.platform = "Windows".into();
    assert_eq!(c.hello_with(&bad).await.into_result().unwrap_err().code, 4005);

    // A connection without requests is closed after idle_timeout_ms; heartbeats keep it open.
    let mut c = Client::connect(addr).await;
    c.hello("windows", WINDOWS_TARGET, "0.0.1").await;
    for _ in 0..3 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        c.send(&UpdateUpstream::Heartbeat(Heartbeat { ts_ms: 1 })).await;
        assert!(matches!(c.recv().await, Some(UpdateDownstream::Heartbeat(_))));
    }
    let quiet = Instant::now();
    assert!(c.closed().await);
    assert!(quiet.elapsed() >= Duration::from_millis(300), "{:?}", quiet.elapsed());
    sys.shutdown().await;

    // Without loopback among the allowed peers a relay header from it is refused; a direct
    // connection from loopback still works.
    let sys = start(update_cfg(dir.path(), &root, |c| {
        c.allowed_peers = vec!["192.0.2.10".parse().unwrap()]
    }))
    .await;
    let addr = sys.client_update_addr.unwrap();
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(&RelayHeader::new("203.0.113.5:40000".parse().unwrap(), 1).encode())
        .await
        .unwrap();
    let mut refused = Client::over(s);
    refused
        .send(&UpdateUpstream::Hello(UpdateHello {
            json: Hello::new(TRADING_APP_NAME, "windows", WINDOWS_TARGET, v("0.0.1"))
                .encode()
                .unwrap()
                .into(),
        }))
        .await;
    assert!(refused.closed().await);
    let mut direct = Client::connect(addr).await;
    assert!(direct.hello("windows", WINDOWS_TARGET, "0.0.1").await.latest.is_some());
    let (_, metrics) = http_get(sys.admin_addr.unwrap(), "/metrics").await;
    assert!(
        metrics.contains("system_client_update_connections_total{result=\"rejected\"} 1"),
        "{metrics}"
    );
    sys.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unreadable_root_answers_6000() {
    let dir = tempfile::tempdir().unwrap();
    // A file where the root directory belongs.
    let root = dir.path().join("updates");
    std::fs::write(&root, b"not a directory").unwrap();
    let sys = start(update_cfg(dir.path(), &root, |_| {})).await;
    let mut c = Client::connect(sys.client_update_addr.unwrap()).await;
    let e = c
        .hello_with(&Hello::new(TRADING_APP_NAME, "windows", WINDOWS_TARGET, v("0.0.1")))
        .await
        .into_result()
        .unwrap_err();
    assert_eq!(reason(&e), (6000, "catalog_unavailable"));
    assert!(e.retriable);
    assert!(admin_view(&sys).await["root_state"]
        .as_str()
        .unwrap()
        .starts_with("error"));
    sys.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_listener_is_off_by_default_and_a_bind_failure_fails_startup() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = update_cfg(dir.path(), &dir.path().join("updates"), |_| {});
    cfg.client_update.enabled = false;
    let sys = start(cfg).await;
    assert!(sys.client_update_addr.is_none());
    let (code, _) = http_get(sys.admin_addr.unwrap(), "/admin/client-update").await;
    assert_eq!(code, 404);
    let (_, ready) = http_get(sys.admin_addr.unwrap(), "/ready").await;
    assert_eq!(
        serde_json::from_str::<Value>(&ready).unwrap()["client_update"],
        json!({"enabled": false})
    );
    sys.shutdown().await;

    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let busy = taken.local_addr().unwrap().to_string();
    let cfg = update_cfg(dir.path(), &dir.path().join("updates"), |c| c.bind = busy.clone());
    let err = bootstrap::start(cfg).await.err().expect("the bind fails");
    assert_eq!(err.exit_code(), 4, "{err}");
    assert!(err.to_string().contains("client-update listener"), "{err}");
}
