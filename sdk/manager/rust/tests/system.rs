//! The manager client against the real kunlun-system (manager listener and store) and the real
//! kunlun-data (system store on SQLite), both in the test process, over real TCP:
//!
//! - through an in-process gateway over TLS (first frame `0x02` relayed to K24 with the relay
//!   header): fund wizard, account creation, lists, audit rows carrying the client address,
//!   the store status;
//! - directly on loopback: a write refused with E6100 while kunlun-data is down waits in the
//!   retry queue and completes, with the same `request_id`, once kunlun-data is back;
//! - through a gateway with backup ports: nothing listens on the primary address, so the login
//!   reaches a backup port; when that port is cut, the session resumes on the next one.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kunlun_common::manager::event::StoreModeEvent;
use kunlun_common::manager::model::StoreMode;
use kunlun_common::manager::ops::{
    AccountCreate, AccountList, AuditList, FirstManager, FundCreate, Op, PnlAccountDays, PnlFundBoard, PnlFundDays,
};
use kunlun_common::manager::{Call, EventBody};
use kunlun_common::market::Market;
use kunlun_common::position::Ccy;
use kunlun_common::redundant_channel_config::load_from_toml_str;
use kunlun_gateway::config::GatewayConfig;
use kunlun_gateway::tls::{acceptor_from_der, generate_dev_certificate};
use kunlun_manager_client::{Endpoint, EntryState, Events, ManagerClient, ManagerEvent, ReconnectPolicy, TrustAnchor};
use kunlun_system::bootstrap::{self, SystemHandle};
use kunlun_system::config::SystemConfig;
use tokio::sync::oneshot;

const WAIT: Duration = Duration::from_secs(30);
const ADMIN_PW: &str = "admin-password-1";

fn free_addr() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    format!("127.0.0.1:{}", l.local_addr().unwrap().port())
}

fn cheap_hash(pw: &str) -> String {
    kunlun_common::customer::hash_password_with(pw, argon2::Params::new(256, 1, 1, None).unwrap()).unwrap()
}

/// kunlun-data in the test process, its system store on SQLite under `dir`.
struct Data {
    stop: oneshot::Sender<()>,
    handle: tokio::task::JoinHandle<Result<kunlun_data::app::ShutdownReport, kunlun_data::app::DataError>>,
}

impl Data {
    /// Starts kunlun-data and returns once its admin interface answers `/ready` with 200: its
    /// database is connected and migrated, so a query that reads it (such as a fund's days) is
    /// served from the first try.
    async fn start(dir: &Path, addr: &str) -> Self {
        let mut cfg = kunlun_data::config::DataConfig::default();
        cfg.data.data_dir = dir.join("data");
        cfg.data.metrics_interval_ms = 0;
        cfg.database.backend = kunlun_data::config::DbBackend::Sqlite;
        cfg.database.sqlite_path = dir.join("db").join("kunlun.sqlite3");
        cfg.ingest.bind = addr.to_string();
        cfg.ingest.allowed_peers = vec!["127.0.0.1".parse().unwrap()];
        cfg.admin.bind = free_addr();
        cfg.shutdown.grace_ms = 2_000;
        let admin: SocketAddr = cfg.admin.bind.parse().unwrap();
        let (stop, rx) = oneshot::channel::<()>();
        let handle = tokio::spawn(kunlun_data::app::run(cfg, async move {
            let _ = rx.await;
        }));
        let deadline = tokio::time::Instant::now() + WAIT;
        while ready_status(admin).await != Some(200) {
            assert!(!handle.is_finished(), "kunlun-data stopped while starting");
            assert!(
                tokio::time::Instant::now() < deadline,
                "kunlun-data was not ready in time"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Self { stop, handle }
    }

    async fn stop(self) {
        let _ = self.stop.send(());
        let _ = tokio::time::timeout(WAIT, self.handle).await;
    }
}

/// The status code of `GET /ready` on kunlun-data's admin interface at `admin`; `None` while it
/// cannot be reached or does not answer.
async fn ready_status(admin: SocketAddr) -> Option<u16> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut s = tokio::net::TcpStream::connect(admin).await.ok()?;
    s.write_all(b"GET /ready HTTP/1.0\r\nHost: localhost\r\n\r\n")
        .await
        .ok()?;
    let mut out = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), s.read_to_end(&mut out))
        .await
        .ok()?
        .ok()?;
    String::from_utf8_lossy(&out).split_whitespace().nth(1)?.parse().ok()
}

/// kunlun-system with its store on `data_addr`, the manager listener on a free port and the
/// first admin `admin` / [`ADMIN_PW`].
async fn start_system(dir: &Path, data_addr: &str) -> SystemHandle {
    let mut cfg = SystemConfig::default();
    cfg.system.bind = free_addr();
    cfg.system.data_dir = dir.join("system");
    cfg.system.schedule_check_interval_ms = 200;
    cfg.launcher.enabled = false;
    cfg.order_heartbeat.enabled = false;
    cfg.store.enabled = true;
    cfg.store.data_addr = data_addr.to_string();
    cfg.store.request_timeout_ms = 1_500;
    cfg.store.in_doubt_retry_ms = 200;
    cfg.store.open_retry_ms = 100;
    cfg.store.load_retry_ms = 200;
    cfg.store.status_poll_ms = 300;
    cfg.store.retry_after_ms = 300;
    cfg.store.retry_after_starting_ms = 200;
    cfg.manager.enabled = true;
    cfg.manager.bind = "127.0.0.1:0".into();
    cfg.manager.password_hash_memory_kib = 256;
    cfg.manager.password_hash_iterations = 1;
    cfg.bootstrap.admin_password_hash = cheap_hash(ADMIN_PW);
    cfg.redundant_channel = load_from_toml_str(
        "[redundant_channel.overrides.system_store]\nreconnect_backoff_initial_us = 20000\nreconnect_backoff_max_us = 100000\n"
    ).unwrap();
    cfg.validate().unwrap();
    let sys = bootstrap::start(cfg).await.unwrap();
    let store = sys.store.clone().unwrap();
    let deadline = tokio::time::Instant::now() + WAIT;
    while !(store.mode().mode == StoreMode::Normal && store.read().has_admin()) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "kunlun-system never loaded its state ({:?})",
            store.mode()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    sys
}

async fn wait_for(events: &mut Events, what: &str, want: impl Fn(&ManagerEvent) -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let ev = tokio::time::timeout_at(deadline, events.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
        if want(&ev.unwrap_or_else(|| panic!("events ended before {what}"))) {
            return;
        }
    }
}

fn store_mode_is(e: &ManagerEvent, mode: StoreMode) -> bool {
    matches!(e, ManagerEvent::Server { event } if matches!(&event.body, EventBody::StoreMode(StoreModeEvent { mode: m, .. }) if *m == mode))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn through_the_gateway_into_kunlun_system_and_kunlun_data() {
    let dir = tempfile::tempdir().unwrap();
    let data_addr = free_addr();
    let data = Data::start(dir.path(), &data_addr).await;
    let sys = start_system(dir.path(), &data_addr).await;

    let dev = generate_dev_certificate(&["localhost".into(), "127.0.0.1".into()]).unwrap();
    let ca = dev.ca_pem.clone();
    let mut gcfg = GatewayConfig::default();
    gcfg.gateway.bind = "127.0.0.1:0".into();
    gcfg.tls.dev_self_signed = true;
    gcfg.dispatch.addr = free_addr();
    gcfg.manager.enabled = true;
    gcfg.manager.system_addr = sys.manager_addr.unwrap().to_string();
    let gw = kunlun_gateway::server::start_with_tls(gcfg, Some(acceptor_from_der(dev.chain, dev.key).unwrap()), None)
        .await
        .unwrap();

    // A wrong certificate authority is a TLS error, not a login refusal.
    let other = generate_dev_certificate(&["localhost".into()]).unwrap();
    let wrong_endpoint = Endpoint::Gateway {
        addr: gw.addr.to_string(),
        trust: TrustAnchor::CaPem(other.ca_pem.into_bytes()),
        backup_ports: Vec::new(),
    };
    let wrong = ManagerClient::builder(wrong_endpoint, "admin", ADMIN_PW)
        .connect()
        .await
        .unwrap_err();
    assert_eq!(wrong.kind(), "tls", "{wrong}");

    let endpoint = Endpoint::Gateway {
        addr: gw.addr.to_string(),
        trust: TrustAnchor::CaPem(ca.into_bytes()),
        backup_ports: Vec::new(),
    };
    let (client, mut events) = ManagerClient::builder(endpoint, "admin", ADMIN_PW)
        .client_version("sdk-test")
        .connect()
        .await
        .unwrap();
    wait_for(&mut events, "the store mode", |e| store_mode_is(e, StoreMode::Normal)).await;
    assert_eq!(client.session().unwrap().user.username, "admin");

    let created = client
        .fund_create(FundCreate {
            code: "B001".into(),
            name: "Fund One".into(),
            first_manager: Some(FirstManager::New {
                username: "mgr01".into(),
                display_name: String::new(),
                password: None,
            }),
            initial_bank: Vec::new(),
        })
        .await
        .unwrap();
    assert_eq!(created.fund.code, "B001");
    assert_eq!(
        created.temp_password.unwrap().expose().len(),
        16,
        "a one-time password for the first manager"
    );
    let account = client
        .account_create(AccountCreate {
            fund_code: "B001".into(),
            name: "Client one".into(),
            markets: vec![],
            password: None,
        })
        .await
        .unwrap();
    assert_eq!(account.account.full_account.to_string(), "B0010000001");
    let page = client
        .account_list(AccountList {
            fund: Some("B001".into()),
            ..AccountList::default()
        })
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    let audit = client.audit_list(AuditList::default()).await.unwrap();
    let ops: Vec<&str> = audit.items.iter().map(|r| r.op.as_str()).collect();
    assert!(
        ops.contains(&"fund.create") && ops.contains(&"account.create"),
        "{ops:?}"
    );
    let mine: Vec<_> = audit
        .items
        .iter()
        .filter(|r| r.op == "fund.create" || r.op == "account.create")
        .collect();
    assert!(
        mine.iter().all(|r| r.peer_ip.as_deref() == Some("127.0.0.1")),
        "the relay header names the client: {mine:?}"
    );
    let status = client.store_status().await.unwrap();
    assert_eq!(status.mode, StoreMode::Normal);
    // A manager-only failure comes back typed: the fund exists.
    let again = client
        .fund_create(FundCreate {
            code: "B001".into(),
            name: "Again".into(),
            first_manager: None,
            initial_bank: Vec::new(),
        })
        .await
        .unwrap_err();
    assert_eq!((again.code(), again.is_retriable()), (Some(4101), false));
    assert_eq!(
        gw.gateway
            .metrics
            .manager_relays_total
            .load(std::sync::atomic::Ordering::Relaxed),
        1
    );
    // The fund's days come from kunlun-data (none stored yet); its board needs kunlun-position,
    // which this kunlun-system does not ask.
    let fund = |market| PnlFundDays {
        fund: "B001".into(),
        market,
        ccy: None,
        from_day: None,
        to_day: None,
    };
    let days = client.pnl_fund_days(fund(Market::CnA)).await.unwrap();
    assert_eq!((days.ccy, days.days.len(), days.check.is_none()), (Ccy::CNY, 0, true));
    assert_eq!(
        client.pnl_fund_days(fund(Market::Fx)).await.unwrap_err().code(),
        Some(4005),
        "the FX market names its currency"
    );
    let account = PnlAccountDays {
        full_account: "B0010000001".parse().unwrap(),
        market: Market::CnA,
        ccy: None,
        from_day: None,
        to_day: None,
    };
    let days = client.pnl_account_days(account.clone()).await.unwrap();
    assert_eq!(
        (
            days.fund.as_str(),
            days.full_account,
            days.days.len(),
            days.check.is_none()
        ),
        ("B001", Some(account.full_account), 0, true)
    );
    let board = client
        .pnl_fund_board(PnlFundBoard {
            fund: "B001".into(),
            market: Market::CnA,
            ccy: None,
            all_symbols: false,
        })
        .await
        .unwrap_err();
    assert_eq!(
        (board.code(), board.manager_error().and_then(|m| m.reason.as_deref())),
        (Some(4004), Some("not_available"))
    );

    client.close().await;
    gw.shutdown().await;
    sys.shutdown().await;
    data.stop().await;
}

/// TCP forwarder standing in for a gateway port; [`PortForwarder::kill`] stops it listening and
/// cuts the connections it carries.
struct PortForwarder {
    addr: SocketAddr,
    tasks: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
}

impl PortForwarder {
    async fn start(target: SocketAddr) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let tasks = Arc::new(Mutex::new(Vec::new()));
        let conns = tasks.clone();
        let accept = tokio::spawn(async move {
            while let Ok((mut inbound, _)) = listener.accept().await {
                let conn = tokio::spawn(async move {
                    if let Ok(mut outbound) = tokio::net::TcpStream::connect(target).await {
                        let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                    }
                });
                conns.lock().unwrap().push(conn);
            }
        });
        tasks.lock().unwrap().push(accept);
        Self { addr, tasks }
    }

    async fn kill(&self) {
        let tasks = std::mem::take(&mut *self.tasks.lock().unwrap());
        for t in tasks {
            t.abort();
            let _ = t.await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn through_a_backup_port_and_resumed_on_the_next_one() {
    let dir = tempfile::tempdir().unwrap();
    let data_addr = free_addr();
    let data = Data::start(dir.path(), &data_addr).await;
    let sys = start_system(dir.path(), &data_addr).await;

    let dev = generate_dev_certificate(&["localhost".into(), "127.0.0.1".into()]).unwrap();
    let ca = dev.ca_pem.clone();
    let mut gcfg = GatewayConfig::default();
    gcfg.gateway.bind = "127.0.0.1:0".into();
    gcfg.gateway.backup_ports = vec![0, 0];
    gcfg.tls.dev_self_signed = true;
    gcfg.dispatch.addr = free_addr();
    gcfg.manager.enabled = true;
    gcfg.manager.system_addr = sys.manager_addr.unwrap().to_string();
    let gw = kunlun_gateway::server::start_with_tls(gcfg, Some(acceptor_from_der(dev.chain, dev.key).unwrap()), None)
        .await
        .unwrap();

    // Nothing listens on the primary address; the first backup port is a forwarder to the
    // gateway's first backup listener, the second the gateway's second backup listener.
    let first = PortForwarder::start(gw.addrs[1]).await;
    let endpoint = Endpoint::Gateway {
        addr: free_addr(),
        trust: TrustAnchor::CaPem(ca.into_bytes()),
        backup_ports: vec![first.addr.port(), gw.addrs[2].port()],
    };
    let policy = ReconnectPolicy {
        initial_delay: Duration::from_millis(100),
        max_delay: Duration::from_millis(500),
        ..ReconnectPolicy::default()
    };
    let (client, mut events) = ManagerClient::builder(endpoint, "admin", ADMIN_PW)
        .reconnect(policy)
        .connect()
        .await
        .unwrap();
    assert_eq!(client.session().unwrap().user.username, "admin");
    let accepted = |gw: &kunlun_gateway::server::RunningGateway| -> Vec<u64> {
        gw.listeners.iter().map(|l| l.accepted()).collect()
    };
    assert_eq!(accepted(&gw), [0, 1, 0], "the login went through the first backup port");
    assert_eq!(client.connected_addr(), Some(first.addr.to_string()));

    // The first backup port goes away: the session resumes on the second one.
    first.kill().await;
    wait_for(&mut events, "the resumed session", |e| {
        matches!(e, ManagerEvent::LoggedIn { resumed: true, .. })
    })
    .await;
    assert_eq!(accepted(&gw), [0, 1, 1]);
    assert_eq!(client.connected_addr(), Some(gw.addrs[2].to_string()));
    assert_eq!(client.store_status().await.unwrap().mode, StoreMode::Normal);
    assert_eq!(
        gw.gateway
            .metrics
            .manager_relays_total
            .load(std::sync::atomic::Ordering::Relaxed),
        2
    );

    client.close().await;
    gw.shutdown().await;
    sys.shutdown().await;
    data.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_waits_for_kunlun_data_and_completes_when_it_returns() {
    let dir = tempfile::tempdir().unwrap();
    let data_addr = free_addr();
    let data = Data::start(dir.path(), &data_addr).await;
    let sys = start_system(dir.path(), &data_addr).await;
    let endpoint = Endpoint::Direct {
        addr: sys.manager_addr.unwrap().to_string(),
    };
    let (client, mut events) = ManagerClient::builder(endpoint, "admin", ADMIN_PW)
        .connect()
        .await
        .unwrap();
    let _: serde_json::Value = client
        .call(Op::FundCreate(FundCreate {
            code: "B002".into(),
            name: "Fund Two".into(),
            first_manager: None,
            initial_bank: Vec::new(),
        }))
        .await
        .unwrap();

    data.stop().await;
    wait_for(&mut events, "data unavailable", |e| {
        store_mode_is(e, StoreMode::DataUnavailable)
    })
    .await;
    let c = client.clone();
    let write = tokio::spawn(async move {
        let op = Op::AccountCreate(AccountCreate {
            fund_code: "B002".into(),
            name: "Waiting".into(),
            markets: vec![],
            password: None,
        });
        c.request(Call::write("r-wait-1", op)).await
    });
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let snap = client.queue_snapshot();
        if let Some(e) = snap
            .entries
            .iter()
            .find(|e| e.request_id == "r-wait-1" && e.attempt >= 2)
        {
            assert_eq!(
                (e.state, e.reason.as_deref(), e.last_error.as_ref().map(|x| x.code)),
                (EntryState::Retrying, Some("data_unavailable"), Some(6100))
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the write never waited in the queue: {snap:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let data = Data::start(dir.path(), &data_addr).await;
    let answer = tokio::time::timeout(WAIT, write).await.unwrap().unwrap().unwrap();
    assert_eq!(answer.result["account"]["full_account"], "B0020000001");
    assert!(answer.attempts >= 3, "{}", answer.attempts);
    assert!(client.queue_snapshot().entries.is_empty());
    // The same key again is the original result, not a second account.
    let replay = client
        .request(Call::write(
            "r-wait-1",
            Op::AccountCreate(AccountCreate {
                fund_code: "B002".into(),
                name: "Waiting".into(),
                markets: vec![],
                password: None,
            }),
        ))
        .await
        .unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.result["account"]["full_account"], "B0020000001");

    client.close().await;
    sys.shutdown().await;
    data.stop().await;
}
