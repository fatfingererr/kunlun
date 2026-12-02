//! The update client against kunlun-system's real client-update listener (K29) in the test
//! process, serving signed releases from a temporary directory: directly over loopback TCP
//! (`Endpoint::Direct`), and through a real gateway over TLS (`Endpoint::Gateway`), which relays
//! the connection with its relay header. The client checks for the newest release, fetches its
//! manifest and signature (verified with the test key), downloads every file whole and one from
//! an offset, and gets the server's refusals for a version or a path it does not offer. Through
//! the gateway it also reaches a backup port when the primary address refuses, and does not move
//! on to a backup port when a hello was sent and the connection then closed.

#![cfg(feature = "update")]

use std::io::Cursor;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use kunlun_client::update::{check, Endpoint, UpdateClientError, UpdateConnection, UpdateTimeouts};
use kunlun_client::TrustAnchor;
use kunlun_common::client_update::{
    sha256_file, trusted_comment, verify_manifest, AppVersion, ManifestFile, ReleaseNotes, TrustedKeys, UpdateManifest,
    MANIFEST_FILE, MANIFEST_FORMAT, SIGNATURE_FILE, TRADING_APP_NAME,
};
use kunlun_common::wire::update::{Hello, REASON_UNKNOWN_PATH, REASON_UNKNOWN_VERSION};
use kunlun_gateway::config::GatewayConfig;
use kunlun_gateway::server::RunningGateway;
use kunlun_gateway::tls::{acceptor_from_der, generate_dev_certificate};
use kunlun_system::client_update::ClientUpdateServer;
use kunlun_system::config::ClientUpdateConfig;

const TARGET: &str = "x86_64-pc-windows-msvc";
const V1: AppVersion = AppVersion::new(0, 0, 1);
const V2: AppVersion = AppVersion::new(0, 0, 2);

struct Key {
    pk: minisign::PublicKey,
    sk: minisign::SecretKey,
}

impl Key {
    fn new() -> Self {
        let minisign::KeyPair { pk, sk } = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        Self { pk, sk }
    }

    fn trusted(&self) -> TrustedKeys {
        TrustedKeys::from_pub_files([format!(
            "untrusted comment: minisign public key\n{}\n",
            self.pk.to_base64()
        )])
        .unwrap()
    }
}

/// The files of the test release: an executable of three data frames, a template, a document in a
/// folder and an empty file.
fn files() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        (
            "kunlun-trading-app.exe",
            (0..150_000u32).map(|i| (i % 251) as u8).collect(),
        ),
        (".env.example", b"KUNLUN_GUI_LANG=\n".to_vec()),
        ("docs/README.md", b"# kunlun-trading-app 0.0.2\n".to_vec()),
        ("empty.txt", Vec::new()),
    ]
}

/// Writes the signed release `<root>/windows/0.0.2/`.
fn write_release(root: &Path, key: &Key) {
    let dir = root.join("windows").join("0.0.2");
    let mut entries = Vec::new();
    for (path, content) in files() {
        let target = dir.join(path);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, &content).unwrap();
        let (size, sha256) = sha256_file(&target).unwrap();
        entries.push(ManifestFile {
            path: path.into(),
            size,
            sha256,
            exec: path.ends_with(".exe"),
        });
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    let manifest = UpdateManifest {
        format: MANIFEST_FORMAT,
        app: TRADING_APP_NAME.into(),
        version: V2,
        platform: "windows".into(),
        targets: vec![TARGET.into()],
        published_at: "2026-11-20T08:00:00Z".into(),
        commit: "1a2b3c4".into(),
        entry: "kunlun-trading-app.exe".into(),
        env_template: ".env.example".into(),
        notes: Some(ReleaseNotes {
            en: Some("Release 0.0.2".into()),
            zh_cn: Some("版本 0.0.2".into()),
        }),
        files: entries,
        build: None,
    };
    let bytes = serde_json::to_vec_pretty(&manifest).unwrap();
    std::fs::write(dir.join(MANIFEST_FILE), &bytes).unwrap();
    let sig = minisign::sign(
        Some(&key.pk),
        &key.sk,
        Cursor::new(&bytes),
        Some(&trusted_comment(&manifest)),
        Some("test key"),
    )
    .unwrap();
    std::fs::write(dir.join(SIGNATURE_FILE), sig.into_string()).unwrap();
}

fn hello() -> Hello {
    let mut h = Hello::new(TRADING_APP_NAME, "windows", TARGET, V1);
    h.build = Some("cc1f5bc".into());
    h.lang = Some("en".into());
    h
}

fn timeouts() -> UpdateTimeouts {
    UpdateTimeouts {
        connect: Duration::from_secs(5),
        read: Duration::from_secs(10),
    }
}

fn free_addr() -> String {
    format!(
        "127.0.0.1:{}",
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    )
}

/// A gateway with one backup port that relays update connections to `system_addr`, and its CA.
fn gateway(rt: &tokio::runtime::Runtime, system_addr: String) -> (RunningGateway, String) {
    let dev = generate_dev_certificate(&["localhost".into(), "127.0.0.1".into()]).unwrap();
    let mut gcfg = GatewayConfig::default();
    gcfg.gateway.bind = "127.0.0.1:0".into();
    gcfg.gateway.backup_ports = vec![0];
    gcfg.tls.dev_self_signed = true;
    gcfg.dispatch.addr = free_addr();
    gcfg.client_update.enabled = true;
    gcfg.client_update.system_addr = system_addr;
    let gw = rt
        .block_on(kunlun_gateway::server::start_with_tls(
            gcfg,
            Some(acceptor_from_der(dev.chain, dev.key).unwrap()),
            None,
        ))
        .unwrap();
    (gw, dev.ca_pem)
}

/// Checks, verifies the manifest, downloads every file and compares it with the release.
fn update_through(endpoint: &Endpoint, keys: &TrustedKeys) {
    let result = check(endpoint, &hello(), timeouts()).unwrap();
    assert!(result.update_available);
    assert_eq!(result.current, V1);
    let latest = result.latest.expect("0.0.2 is offered");
    assert_eq!((latest.version, latest.files, latest.signed), (V2, 4, true));
    assert_eq!(
        latest.total_bytes,
        files().iter().map(|(_, c)| c.len() as u64).sum::<u64>()
    );
    assert_eq!(latest.notes.unwrap().en.as_deref(), Some("Release 0.0.2"));

    let mut conn = UpdateConnection::open(endpoint, &hello(), timeouts()).unwrap();
    let reply = conn.manifest(V2).unwrap();
    let signature = reply.signature.expect("the release is signed");
    let verified = verify_manifest(reply.manifest.as_bytes(), &signature, keys).unwrap();
    let manifest = verified.manifest;
    assert!(manifest.supports_target(TARGET));
    let never = AtomicBool::new(false);
    for (path, content) in files() {
        let entry = manifest.file(path).unwrap();
        let mut sink = Vec::new();
        let end = conn
            .download(V2, path, 0, entry.size, &mut sink, |_| {}, &never)
            .unwrap();
        assert_eq!(
            (end, sink.as_slice()),
            (content.len() as u64, content.as_slice()),
            "{path}"
        );
    }
    // Resumed from an offset inside the second data frame.
    let exe = manifest.file("kunlun-trading-app.exe").unwrap();
    let mut tail = Vec::new();
    conn.download(V2, &exe.path, 70_000, exe.size, &mut tail, |_| {}, &never)
        .unwrap();
    assert_eq!(tail, &files()[0].1[70_000..]);

    // What the server does not offer is refused and the connection stays usable.
    let err = conn.manifest(AppVersion::new(0, 0, 9)).unwrap_err();
    assert!(
        err.server_error()
            .is_some_and(|e| e.code == 4005 && e.has_reason(REASON_UNKNOWN_VERSION)),
        "{err:?}"
    );
    let err = conn
        .download(V2, "missing.txt", 0, 1, &mut Vec::new(), |_| {}, &never)
        .unwrap_err();
    assert!(
        err.server_error()
            .is_some_and(|e| e.code == 4005 && e.has_reason(REASON_UNKNOWN_PATH)),
        "{err:?}"
    );
    assert_eq!(conn.manifest(V2).unwrap().manifest, reply.manifest);
    conn.close();
}

#[test]
fn updates_from_kunlun_system_directly_and_through_the_gateway() {
    let dir = tempfile::tempdir().unwrap();
    let key = Key::new();
    write_release(dir.path(), &key);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();

    let cfg = ClientUpdateConfig {
        enabled: true,
        bind: "127.0.0.1:0".into(),
        root: dir.path().to_path_buf(),
        rescan_ms: 0,
        max_bytes_per_sec: 0,
        ..ClientUpdateConfig::default()
    };
    let system = rt.block_on(ClientUpdateServer::start(&cfg)).unwrap();
    let system_addr = system.local_addr().to_string();

    update_through(
        &Endpoint::Direct {
            addr: system_addr.clone(),
        },
        &key.trusted(),
    );

    let dev = generate_dev_certificate(&["localhost".into(), "127.0.0.1".into()]).unwrap();
    let mut gcfg = GatewayConfig::default();
    gcfg.gateway.bind = "127.0.0.1:0".into();
    gcfg.tls.dev_self_signed = true;
    gcfg.dispatch.addr = format!(
        "127.0.0.1:{}",
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    );
    gcfg.client_update.enabled = true;
    gcfg.client_update.system_addr = system_addr;
    let gw = rt
        .block_on(kunlun_gateway::server::start_with_tls(
            gcfg,
            Some(acceptor_from_der(dev.chain, dev.key).unwrap()),
            None,
        ))
        .unwrap();
    let endpoint = Endpoint::Gateway {
        addr: gw.addr.to_string(),
        trust: TrustAnchor::CaPem(dev.ca_pem.into_bytes()),
        backup_ports: Vec::new(),
    };
    update_through(&endpoint, &key.trusted());

    // A gateway certificate that the trust anchor does not vouch for fails the handshake.
    let other = generate_dev_certificate(&["127.0.0.1".into()]).unwrap();
    let wrong = Endpoint::Gateway {
        addr: gw.addr.to_string(),
        trust: TrustAnchor::CaPem(other.ca_pem.into_bytes()),
        backup_ports: Vec::new(),
    };
    let err = check(&wrong, &hello(), timeouts()).unwrap_err();
    assert!(matches!(err, UpdateClientError::Tls(_)), "{err:?}");

    rt.block_on(system.stop());
}

#[test]
fn a_refused_primary_address_moves_on_to_the_backup_port() {
    let dir = tempfile::tempdir().unwrap();
    let key = Key::new();
    write_release(dir.path(), &key);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let cfg = ClientUpdateConfig {
        enabled: true,
        bind: "127.0.0.1:0".into(),
        root: dir.path().to_path_buf(),
        rescan_ms: 0,
        max_bytes_per_sec: 0,
        ..ClientUpdateConfig::default()
    };
    let system = rt.block_on(ClientUpdateServer::start(&cfg)).unwrap();
    let (gw, ca) = gateway(&rt, system.local_addr().to_string());

    // Nothing listens on the primary address: every connection goes to the backup port.
    let endpoint = Endpoint::Gateway {
        addr: free_addr(),
        trust: TrustAnchor::CaPem(ca.into_bytes()),
        backup_ports: vec![gw.addrs[1].port()],
    };
    update_through(&endpoint, &key.trusted());
    assert_eq!(gw.listeners[0].accepted(), 0);
    assert_eq!(gw.listeners[1].accepted(), 2, "the check and the update connection");

    rt.block_on(gw.shutdown());
    rt.block_on(system.stop());
}

#[test]
fn a_hello_closed_without_an_answer_does_not_move_on_to_the_backup_port() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    // A client-update listener that takes the relayed hello and closes without an answer.
    let closer = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let closer_addr = closer.local_addr().unwrap().to_string();
    rt.spawn(async move {
        while let Ok((mut s, _)) = closer.accept().await {
            let mut buf = [0u8; 256];
            let _ = tokio::io::AsyncReadExt::read(&mut s, &mut buf).await;
        }
    });
    let (gw, ca) = gateway(&rt, closer_addr);
    let endpoint = Endpoint::Gateway {
        addr: gw.addrs[0].to_string(),
        trust: TrustAnchor::CaPem(ca.into_bytes()),
        backup_ports: vec![gw.addrs[1].port()],
    };
    let err = check(&endpoint, &hello(), timeouts()).unwrap_err();
    assert!(
        matches!(err, UpdateClientError::Closed | UpdateClientError::Io(_)) && err.is_connection_lost(),
        "{err:?}"
    );
    assert_eq!(
        (gw.listeners[0].accepted(), gw.listeners[1].accepted()),
        (1, 0),
        "one connection reached the server"
    );
    rt.block_on(gw.shutdown());
}
