//! Session audit events reach kunlun-data's K11 intake when `[data_log]` is enabled.
//!
//! A fake K11 server (`redundant_tcp_server`, cumulative ack) decodes the `LogBatch` payloads sent
//! by dispatch's reporter. account is not running, which does not affect logins.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use kunlun_common::account_id::FullAccount;
use kunlun_common::customer::{dma_signature, hash_password_with};
use kunlun_common::data_log::{AuditRecord, LogBatch};
use kunlun_common::error::RejectCode;
use kunlun_common::redundant_channel_config::load_from_toml_str;
use kunlun_common::redundant_tcp_server::{start_redundant_tcp_server, InboundPayload};
use kunlun_common::wire::client::{ClientCodec, Credential, Downstream, Login, Upstream};
use kunlun_dispatch::bootstrap::start;
use kunlun_dispatch::config::DispatchConfig;
use kunlun_dispatch::relay_header::RelayHeader;
use parking_lot::Mutex;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_util::codec::Framed;

const SECRET_HEX: &str = "6b756e6c756e2d653265";
const ACCOUNT_A: &str = "A0010000001";
const ACCOUNT_B: &str = "B0010000002";
const PASSWORD: &str = "pw-for-test";
const WAIT: Duration = Duration::from_secs(10);

type Client = Framed<TcpStream, ClientCodec>;

fn fa(s: &str) -> FullAccount {
    s.parse().unwrap()
}

fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn clients_file(dir: &tempfile::TempDir) -> PathBuf {
    let hash = hash_password_with(PASSWORD, argon2::Params::new(8, 1, 1, None).unwrap()).unwrap();
    let text = format!(
        r#"
[[client]]
full_account = "{ACCOUNT_A}"
status = "active"
markets = ["fx"]
password_hash = "{hash}"
[client.dma]
user_id = "dma01"
api_secret = "{SECRET_HEX}"
allowed_ips = ["127.0.0.1"]

[[client]]
full_account = "{ACCOUNT_B}"
status = "active"
markets = ["fx"]
password_hash = "{hash}"
"#
    );
    let path = dir.path().join("clients.toml");
    std::fs::write(&path, text).unwrap();
    path
}

/// `(boot_id, service, seq, record)` of every audit record received.
type Received = Arc<Mutex<Vec<(u64, String, u64, AuditRecord)>>>;

/// K11 intake that keeps the audit records and acknowledges each payload after keeping it.
fn fake_data() -> (String, Received) {
    let addr = format!("127.0.0.1:{}", free_port());
    let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
    tokio::spawn(start_redundant_tcp_server(addr.clone(), tx, 1, 2, "data    "));
    let received: Received = Arc::new(Mutex::new(Vec::new()));
    let store = received.clone();
    tokio::spawn(async move {
        while let Some(p) = rx.recv().await {
            if let Ok(batch) = LogBatch::decode(&p.payload) {
                let mut g = store.lock();
                for a in batch.audits {
                    g.push((batch.boot_id, batch.service.clone(), a.seq, a.item));
                }
            }
            let _ = p.committer.commit(p.seq).await;
        }
    });
    (addr, received)
}

async fn wait_for(received: &Received, n: usize) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while received.lock().len() < n {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{} of {n} audit records arrived: {:?}",
            received.lock().len(),
            received.lock()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn relay_login(addr: SocketAddr, account: &str, password: &str, client: SocketAddr) -> (Client, Downstream) {
    let mut tcp = TcpStream::connect(addr).await.unwrap();
    tcp.write_all(&RelayHeader::new(client, now_ms()).encode())
        .await
        .unwrap();
    let mut c = Framed::new(tcp, ClientCodec);
    c.send(&Upstream::Login(Login {
        full_account: fa(account),
        credential: Credential::Password(password.into()),
    }))
    .await
    .unwrap();
    let resp = tokio::time::timeout(WAIT, c.next()).await.unwrap().unwrap().unwrap();
    (c, resp)
}

async fn dma_login(addr: SocketAddr) -> (Client, u64) {
    let key: Vec<u8> = (0..SECRET_HEX.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&SECRET_HEX[i..i + 2], 16).unwrap())
        .collect();
    let ts = now_ms();
    let login = Upstream::Login(Login {
        full_account: fa(ACCOUNT_A),
        credential: Credential::ApiKey {
            user_id: "dma01".into(),
            ts_ms: ts,
            signature: dma_signature(&key, &fa(ACCOUNT_A), "dma01", ts),
        },
    });
    let mut c = Framed::new(TcpStream::connect(addr).await.unwrap(), ClientCodec);
    c.send(&login).await.unwrap();
    match tokio::time::timeout(WAIT, c.next()).await.unwrap().unwrap().unwrap() {
        Downstream::LoginResponse(r) if r.accepted => (c, r.session_id),
        other => panic!("DMA login failed: {other:?}"),
    }
}

fn find<'a>(all: &'a [(u64, String, u64, AuditRecord)], kind: &str, session: Option<u64>) -> &'a AuditRecord {
    &all.iter()
        .find(|(_, _, _, a)| a.kind == kind && (session.is_none() || a.session_id == session))
        .unwrap_or_else(|| panic!("no {kind} for session {session:?} in {all:?}"))
        .3
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn logins_failures_and_closes_are_audited_in_kunlun_data() {
    let dir = tempfile::tempdir().unwrap();
    let (data_addr, received) = fake_data();
    let mut cfg = DispatchConfig::default();
    cfg.relay.bind = "127.0.0.1:0".into();
    cfg.dma.enabled = true;
    cfg.dma.bind = "127.0.0.1:0".into();
    cfg.http.bind = "127.0.0.1:0".into();
    cfg.reply_ingress.bind = format!("127.0.0.1:{}", free_port());
    cfg.account_link.addr = format!("127.0.0.1:{}", free_port());
    cfg.customer.clients_path = Some(clients_file(&dir));
    cfg.data_log.enabled = true;
    cfg.data_log.addr = data_addr;
    cfg.data_log.flush_interval_ms = 20;
    cfg.data_log.stats_interval_ms = 0;
    cfg.redundant_channel = load_from_toml_str(
        "[redundant_channel.overrides.data_log]\nreconnect_backoff_initial_us = 20000\nreconnect_backoff_max_us = 200000\n"
    ).unwrap();
    let dispatch = start(cfg).await.unwrap();

    // Relay login, then the client goes away.
    let web: SocketAddr = "203.0.113.9:40000".parse().unwrap();
    let (c, resp) = relay_login(dispatch.relay_addr, ACCOUNT_A, PASSWORD, web).await;
    let web_sid = match resp {
        Downstream::LoginResponse(r) if r.accepted => r.session_id,
        other => panic!("{other:?}"),
    };
    drop(c);
    // Wrong password.
    let (_bad, resp) = relay_login(dispatch.relay_addr, ACCOUNT_B, "wrong", web).await;
    assert!(matches!(resp, Downstream::LoginResponse(r) if !r.accepted));
    // DMA session that stays open until shutdown.
    let (_dma, dma_sid) = dma_login(dispatch.dma_addr.unwrap()).await;
    wait_for(&received, 4).await;

    {
        let all = received.lock();
        let login = find(&all, "login", Some(web_sid));
        assert_eq!(login.service, "dispatch");
        assert_eq!(login.full_account, Some(fa(ACCOUNT_A)));
        assert_eq!(login.detail["origin"], "relay");
        assert_eq!(login.detail["peer"], "203.0.113.9:40000");
        assert!(login.detail.get("user_id").is_none());

        let closed = find(&all, "session_closed", Some(web_sid));
        assert_eq!(closed.full_account, Some(fa(ACCOUNT_A)));
        assert_eq!(closed.detail["reason"], "client_closed");
        assert!(closed.detail["duration_ms"].is_u64());

        let failed = find(&all, "login_failed", None);
        assert_eq!(failed.full_account, Some(fa(ACCOUNT_B)));
        assert_eq!(failed.session_id, None);
        assert_eq!(failed.detail["code"], RejectCode::LoginFailed.as_u16());
        assert_eq!(failed.detail["origin"], "relay");
        assert!(
            !failed.detail.to_string().contains("wrong"),
            "the password never appears: {}",
            failed.detail
        );

        let dma = find(&all, "login", Some(dma_sid));
        assert_eq!(dma.detail["origin"], "dma");
        assert_eq!(dma.detail["user_id"], "dma01");
    }

    // Shutdown closes the DMA session and sends its close event before returning.
    dispatch.shutdown().await;
    let all = received.lock().clone();
    let closed = find(&all, "session_closed", Some(dma_sid));
    assert_eq!(closed.detail["reason"], "shutdown");
    assert_eq!(all.len(), 5, "{all:?}");

    // One reporter identity, one counter from 1, no gaps or repeats.
    let boot_id = all[0].0;
    assert!(all.iter().all(|(b, s, _, _)| *b == boot_id && s == "dispatch"));
    let mut seqs: Vec<u64> = all.iter().map(|(_, _, s, _)| *s).collect();
    seqs.sort();
    assert_eq!(seqs, [1, 2, 3, 4, 5]);
}
