//! kunlun-cli end to end: TLS through a real gateway to a real dispatch (fake account, fake reply,
//! fake position), running the executable with `--script`. The fake account also answers query
//! kind 11 (the tasks) and sends notification kind 7, so the tasks travel the real path from
//! account to the client. The fake position answers on dispatch's position link (K15) the cash
//! (kind 9), the positions with their drawdowns (kind 5, argument 3) and the account PnL with the
//! account's drawdown (kind 6, argument 1). The gateway has a backup listener: a run whose `--addr`
//! nothing listens on logs in through it with `--backup-ports`. Every other run passes
//! `--backup-ports none`, so no run tries the default backup ports of this computer.

use std::sync::Arc;
use std::time::Duration;

use kunlun_common::account_id::FullAccount;
use kunlun_common::customer::hash_password_with;
use kunlun_common::engine::{CancelReject, CxlRejResponseTo, OrdStatus};
use kunlun_common::error::RejectCode;
use kunlun_common::fix_protocol::dialect::{encode_cancel_reject, Header};
use kunlun_common::market::{Market, Price};
use kunlun_common::position::wire::encode_answer;
use kunlun_common::position::{
    Amount, CashSnapshot, Ccy, DrawdownTrack, DrawdownWindow, MarkKind, PnlAmounts, PnlDrawdown, PnlSnapshot,
    PositionDrawdown, PositionQuery, PositionSnapshot, TradeClass,
};
use kunlun_common::redundant_channel::{run_reconnect_loop, AckModel, RedundantChannel, RedundantConfig};
use kunlun_common::redundant_tcp_server::{start_redundant_tcp_server, InboundPayload, SessionPushHandle};
use kunlun_common::task::{Goal, GoalCmp, TaskChanged, TaskEntry, TaskGoals, TaskStatus, Tasks, TasksHeader};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE, STATUS_ERR, STATUS_OK};
use kunlun_common::ver11_protocol;
use kunlun_common::wire::client::{MsgType, OrderStatus, QueryBody, QueryKind, QueryResponse, Reject};
use kunlun_common::wire::link::{DownBody, Hello, LinkDown, LinkUp, Target, UpBody, LINK_PROTOCOL_VERSION};
use kunlun_common::PayloadKind;
use kunlun_gateway::config::GatewayConfig;
use kunlun_gateway::tls::{acceptor_from_der, generate_dev_certificate};
use tokio::sync::mpsc;

const ACCOUNT: &str = "A0010000001";
const PASSWORD: &str = "cli-test-pw";

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Push handle of the dispatch connection, for downlink messages from the fake account.
type Push = Arc<tokio::sync::Mutex<Option<Arc<SessionPushHandle>>>>;

fn fake_account() -> (String, mpsc::UnboundedReceiver<LinkUp>, Push) {
    let addr = format!("127.0.0.1:{}", free_port());
    let (tx, mut rx) = mpsc::channel::<InboundPayload>(256);
    tokio::spawn(start_redundant_tcp_server(addr.clone(), tx, 1, 2, "account "));
    let (up_tx, up_rx) = mpsc::unbounded_channel();
    let push: Push = Arc::default();
    let handle = push.clone();
    tokio::spawn(async move {
        while let Some(inbound) = rx.recv().await {
            *handle.lock().await = Some(inbound.push_handle.clone());
            if let Ok(up) = LinkUp::decode(&inbound.payload) {
                if matches!(up.body, UpBody::Hello(_)) {
                    let ack = LinkDown {
                        target: Target::All,
                        body: DownBody::HelloAck(Hello {
                            boot_id: 5,
                            protocol_version: LINK_PROTOCOL_VERSION,
                        }),
                    };
                    let _ = inbound.push_handle.push(&ack.encode().unwrap()).await;
                }
                let _ = up_tx.send(up);
            }
            let _ = inbound.committer.commit(inbound.seq).await;
        }
    });
    (addr, up_rx, push)
}

/// A stand-in kunlun-position on dispatch's position link (K15), answering each query in one part:
/// deposits of 1,000,000 CNY (kind 9), one A-share position whose round started at 0 on
/// 2026-11-19 and peaked at 5,459.10 with a max drawdown of 6,000.00 at the last close, its P&L to
/// date now -1,040.90 (kind 5, argument 3), and the account's row with the same window and P&L to
/// date (kind 6, argument 1). Anything else gets an empty answer.
fn fake_position() -> String {
    let addr = format!("127.0.0.1:{}", free_port());
    let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
    tokio::spawn(start_redundant_tcp_server(addr.clone(), tx, 1, 2, "position"));
    let a = |s: &str| -> Amount { s.parse().unwrap() };
    let figures = PnlAmounts {
        cum_realized: a("1464.1"),
        unrealized: a("-2505"),
        ..PnlAmounts::default()
    };
    let window = DrawdownWindow {
        since_day: 20261119,
        base: Amount::ZERO,
        peak: a("5459.1"),
        mdd: a("6000"),
    };
    let position = PositionSnapshot {
        market: Market::CnA,
        symbol: "600000".into(),
        trade_class: TradeClass::Cash,
        ccy: Ccy::CNY,
        trading_day: 20261124,
        q_open: 5000,
        qty: 5000,
        lots: 1,
        cost: a("52505"),
        avg_cost: Some(Price::new(10_501_000, 6).unwrap()),
        avg_px: Some(Price::new(1_050, 2).unwrap()),
        mark: Some(Price::new(1_000, 2).unwrap()),
        mark_kind: MarkKind::LastTrade,
        mark_ts_us: 1,
        mark_stale: false,
        prev_close: None,
        fifo_rev: 0,
        figures,
    };
    let deposits = CashSnapshot {
        ccy: Ccy::CNY,
        transfers: a("1000000"),
        flows: Amount::ZERO,
        cash: a("1000000"),
        orders: Amount::ZERO,
        margin: Amount::ZERO,
        recallable: a("1000000"),
    };
    tokio::spawn(async move {
        while let Some(inbound) = rx.recv().await {
            let Ok(req) = PositionQuery::decode(&inbound.payload) else {
                let _ = inbound
                    .committer
                    .commit_with_reply(inbound.seq, STATUS_ERR, b"undecodable request")
                    .await;
                continue;
            };
            let body = match req.query.kind {
                QueryKind::AccountCash => QueryBody::Cash(vec![deposits.clone()]),
                QueryKind::PositionsDrawdown => QueryBody::PositionsDrawdown(vec![PositionDrawdown {
                    position: position.clone(),
                    intraday: None,
                    round: None,
                    drawdown: DrawdownTrack {
                        window: Some(window),
                        ended: None,
                    },
                }]),
                QueryKind::AccountPnlDrawdown => QueryBody::PnlDrawdown(vec![PnlDrawdown {
                    pnl: PnlSnapshot {
                        market: Market::CnA,
                        ccy: Ccy::CNY,
                        trading_day: 20261124,
                        positions: 1,
                        figures,
                    },
                    drawdown: Some(window),
                }]),
                _ => QueryBody::Empty,
            };
            let part = QueryResponse {
                request_id: req.query.request_id,
                is_last: true,
                status: 0,
                body,
            };
            let _ = inbound
                .committer
                .commit_with_reply(inbound.seq, STATUS_OK, &encode_answer(&[part]).unwrap())
                .await;
        }
    });
    addr
}

/// The account's tasks: enough of them, with long notes, to take several parts.
fn tasks() -> Tasks {
    let entry = |i: u64| TaskEntry {
        task_id: i,
        rev: 2,
        rev_us: 1,
        changed: vec![],
        substantive: false,
        market: Market::CnA,
        symbol: format!("{:06}", 600_000 + i),
        symbol_name: None,
        ccy: Ccy::CNY,
        goals: TaskGoals {
            qty: Some(Goal::new(GoalCmp::Gte, 20_000)),
            ..TaskGoals::default()
        },
        prev: None,
        deadline: "2026-11-15".parse().unwrap(),
        last_trading_day: None,
        note: Some("分三天建仓，避开午盘".repeat(10)),
        status: TaskStatus::InProgress,
        status_rev: 2,
        judged_from: "2026-11-12".parse().unwrap(),
        assigned_us: 1,
        ended_us: None,
        created_by: "mgr_a001".into(),
        last_eval: None,
    };
    Tasks {
        header: TasksHeader {
            generation: 41,
            published_us: 5,
            last_eval_day: None,
        },
        entries: (1..=200).map(entry).collect(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cli_logs_in_through_gateway_and_runs_script() {
    let dir = tempfile::tempdir().unwrap();
    let hash = hash_password_with(PASSWORD, argon2::Params::new(8, 1, 1, None).unwrap()).unwrap();
    let clients = dir.path().join("clients.toml");
    std::fs
        ::write(&clients, format!("[[client]]\nfull_account = \"{ACCOUNT}\"\nstatus = \"active\"\nmarkets = [\"fx\"]\npassword_hash = \"{hash}\"\n"))
        .unwrap();

    // dispatch + fake account + fake position
    let (account_addr, mut ups, push) = fake_account();
    let mut cfg = kunlun_dispatch::config::DispatchConfig::default();
    cfg.relay.bind = "127.0.0.1:0".into();
    cfg.dma.bind = "127.0.0.1:0".into();
    cfg.http.enabled = false;
    cfg.reply_ingress.bind = format!("127.0.0.1:{}", free_port());
    cfg.account_link.addr = account_addr;
    cfg.account_link.reconnect_backoff_initial_ms = 20;
    cfg.position_link.enabled = true;
    cfg.position_link.addr = fake_position();
    cfg.customer.clients_path = Some(clients);
    let reply_addr = cfg.reply_ingress.bind.clone();
    let dispatch = kunlun_dispatch::bootstrap::start(cfg).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !dispatch.ctx.link.is_ready() || !dispatch.ctx.readiness().position_link_up {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // gateway with a development certificate; its CA goes to a temporary file for --ca
    let dev = generate_dev_certificate(&["localhost".into(), "127.0.0.1".into()]).unwrap();
    let ca_path = dir.path().join("gateway-dev-ca.pem");
    std::fs::write(&ca_path, &dev.ca_pem).unwrap();
    let mut gcfg = GatewayConfig::default();
    gcfg.gateway.bind = "127.0.0.1:0".into();
    gcfg.gateway.backup_ports = vec![0];
    gcfg.tls.dev_self_signed = true;
    gcfg.dispatch.addr = dispatch.relay_addr.to_string();
    let gw = kunlun_gateway::server::start_with_tls(gcfg, Some(acceptor_from_der(dev.chain, dev.key).unwrap()), None)
        .await
        .unwrap();

    // answer a new order with an OrderStatus carrying a server ClOrdID, a cancel with a 35=9,
    // and a replace with a Reject echoing its client_ref
    let reply = {
        let rc = RedundantConfig {
            channel_label: "reply_dispatch".into(),
            slot_count: 1,
            ack_model: AckModel::Cumulative,
            client_role: "reply   ".into(),
            shard_id: SHARD_ID_NONE,
            ..RedundantConfig::default()
        };
        let ch = RedundantChannel::new(
            ChannelId::new_v4(),
            Arc::new(TcpTransport::new(reply_addr)),
            rc,
            None,
            None,
        );
        tokio::spawn(run_reconnect_loop(ch.clone(), 0));
        while !ch.any_slot_up().await {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        ch
    };
    tokio::spawn(async move {
        while let Some(up) = ups.recv().await {
            let session = up.session_id;
            match up.body {
                UpBody::NewOrder(o) => {
                    let status = OrderStatus {
                        full_account: o.full_account,
                        order_id: 7,
                        client_order_id: "Nrcrr9idbTdz".into(),
                        client_ref: o.client_ref,
                        ord_status: OrdStatus::New,
                        reject_code: 0,
                        ts_us: 1,
                        text: "accepted".into(),
                    };
                    let down = LinkDown {
                        target: Target::Session(session),
                        body: DownBody::OrderStatus(status),
                    };
                    push.lock()
                        .await
                        .as_ref()
                        .unwrap()
                        .push(&down.encode().unwrap())
                        .await
                        .unwrap();
                }
                UpBody::Replace(r) => {
                    let rej = Reject::new(
                        RejectCode::OrderAlreadyClosed,
                        MsgType::Replace,
                        r.client_ref,
                        "order 7 is Filled",
                    );
                    let down = LinkDown {
                        target: Target::Session(session),
                        body: DownBody::Reject(rej),
                    };
                    push.lock()
                        .await
                        .as_ref()
                        .unwrap()
                        .push(&down.encode().unwrap())
                        .await
                        .unwrap();
                }
                UpBody::Query(q) if q.kind == QueryKind::Tasks => {
                    // The account's tasks in one or more parts, then the notification that they
                    // changed, to every session of the account.
                    let pusher = push.lock().await.as_ref().unwrap().clone();
                    for part in tasks().answer(q.request_id) {
                        let down = LinkDown {
                            target: Target::Session(session),
                            body: DownBody::QueryResponse(part),
                        };
                        pusher.push(&down.encode().unwrap()).await.unwrap();
                    }
                    let changed = TaskChanged {
                        generation: 42,
                        ids: vec![12],
                    }
                    .notification(1);
                    let down = LinkDown {
                        target: Target::Account(q.full_account),
                        body: DownBody::Notification(changed),
                    };
                    pusher.push(&down.encode().unwrap()).await.unwrap();
                }
                UpBody::Cancel(c) => {
                    assert_eq!(c.order_id, 7);
                    let fa: FullAccount = ACCOUNT.parse().unwrap();
                    let cr = CancelReject {
                        order_id: 7,
                        full_account: fa,
                        client_order_id: "Cpt4A1mSvhQB".into(),
                        orig_client_order_id: "Nrcrr9idbTdz".into(),
                        market: Market::Fx,
                        ord_status: OrdStatus::Filled,
                        response_to: CxlRejResponseTo::Cancel,
                        reason: 0,
                        text: "too late".into(),
                        transact_time_us: 1_700_000_000_000_000,
                    };
                    let fix = encode_cancel_reject(
                        &cr,
                        &Header::for_market(Market::Fx, "KUNLUN-ORD", 9, false, 1_700_000_000_000_000),
                    );
                    let frame = ver11_protocol::build_for(77, &fa, &fix);
                    reply
                        .send(bytes::Bytes::from(PayloadKind::Ver11Reply.prepend(&frame)))
                        .await
                        .unwrap();
                }
                _ => {}
            }
        }
    });

    let script = dir.path().join("script.txt");
    std::fs
        ::write(
            &script,
            "sell EURUSD 1000 1.2 tif=ioc\nexpect status timeout=10000\ncancel 7\nexpect exec timeout=10000\nreplace 7 qty=500\nexpect reject timeout=10000\nquery since-seq 0\nstatus\nmd sub 600519\nexpect md-result timeout=10000\nmd list\nbars 600519 from=\"2026-11-02 09:30\" to=\"2026-11-02 15:00\" limit=20\ntasks\nexpect query timeout=10000\nexpect notify timeout=10000\npositions\npnl\nexpect query count=2 timeout=10000\n"
        )
        .unwrap();
    let out = tokio::time::timeout(
        Duration::from_secs(60),
        tokio::process::Command::new(env!("CARGO_BIN_EXE_kunlun-cli"))
            .args([
                "--addr",
                &gw.addr.to_string(),
                "--backup-ports",
                "none",
                "--account",
                ACCOUNT,
            ])
            .arg("--ca")
            .arg(&ca_path)
            .arg("--script")
            .arg(&script)
            .args(["--linger-ms", "300"])
            .env("KUNLUN_PASSWORD", PASSWORD)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.contains(&format!("== connected to {} (TLS)", gw.addr)), "{text}");
    assert!(text.contains("<< LOGIN ok"), "{text}");
    assert!(text.contains(">> NEW ref=1 EURUSD 2 qty=1000"), "{text}");
    assert!(
        text.contains("<< STATUS account=A0010000001 ref=1 order_id=7 clordid=Nrcrr9idbTdz 39=0"),
        "{text}"
    );
    assert!(text.contains(">> CANCEL ref=2 order_id=7"), "{text}");
    assert!(text.contains("<< EXEC reply_seq=77 fund=A001"), "{text}");
    assert!(
        text.contains("35=9 order_id=7 clordid=Cpt4A1mSvhQB orig=Nrcrr9idbTdz"),
        "{text}"
    );
    assert!(text.contains(">> REPLACE ref=3 order_id=7 change=Qty(500)"), "{text}");
    assert!(
        text.contains("<< REJECT code=5012(order_already_closed) ref_type=0x12 ref=3"),
        "{text}"
    );
    // This gateway serves no market data: dispatch rejects the request and the SDK ends it at once.
    assert!(text.contains(">> MD SUB request_id=5 600519"), "{text}");
    assert!(
        text.contains("<< REJECT code=4004(unsupported_message) ref_type=0x20 ref=5"),
        "{text}"
    );
    assert!(
        text.contains("<< MD RESULT request_id=5 status=4004(unsupported_message) active=- rejected=-"),
        "{text}"
    );
    assert!(text.contains("== md desired=600519 active=-"), "{text}");
    // Nor bar pages: the SDK ends the request at once as unavailable with the reject code.
    assert!(text.contains(">> BARS 600519 from=2026-11-02 09:30 to=2026-11-02 15:00 tz=Asia/Shanghai period_s=300 limit=20 pages=200 partial=0"), "{text}");
    assert!(
        text.contains("<< REJECT code=4004(unsupported_message) ref_type=0x22 ref=6"),
        "{text}"
    );
    assert!(text.contains("<< BARS page=1 request_id=6 result=unavailable reject=4004(unsupported_message) bars=0 next_cursor=- has_more=0"), "{text}");
    assert!(
        text.contains("== bars 600519 total=0 pages=1 result=unavailable end=failed next_cursor=-"),
        "{text}"
    );
    // The tasks come from the account service through dispatch, assembled from their parts.
    assert!(
        text.contains(
            "<< QUERY request_id=7 status=0 last=true tasks generation=41 published_us=5 last_eval_day=- count=200"
        ),
        "{text}"
    );
    assert!(text.contains("\n     task=12 rev=2 cna 600012 name=- status=in_progress status_rev=2 goals=qty>=20000 deadline=2026-11-15"), "{text}");
    assert!(
        text.contains("<< NOTIFY kind=7 market=- ts_ms=1 text=\"tasks changed generation=42 ids=12\""),
        "{text}"
    );
    // positions and pnl read the cash first (request 8 and 10, not printed) for the deposits; the
    // drawdowns are read at each row's own P&L to date, the percentage over the deposits.
    assert!(text.contains(">> QUERY request_id=9 PositionsDrawdown"), "{text}");
    assert!(
        text.contains(
            "<< QUERY request_id=9 status=0 last=true positions=1\n     cna 600000 cash CNY day=20261124 qty=5000 q_open=5000 lots=1 cost=52505 avg_cost=10.501000 lc=0 since=- ended_lc=0 "
        ),
        "{text}"
    );
    assert!(text.contains(" cum_realized=1464.1 cum_fee=0 cum_tax=0\n       mdd=6500 mdd_pct=0.65% rf=-0.16 dd_since=20261119 peak=5459.1 base=0 ended_mdd=-\n"), "{text}");
    assert!(text.contains(">> QUERY request_id=11 AccountPnlDrawdown"), "{text}");
    assert!(
        text.contains(
            "<< QUERY request_id=11 status=0 last=true pnl=1\n     cna CNY day=20261124 positions=1 day_pnl=0 "
        ),
        "{text}"
    );
    assert!(
        text.contains(" cum_realized=1464.1 cum_fee=0 cum_tax=0 mdd=6500 mdd_pct=0.65% rf=-0.16 dd_since=20261119"),
        "{text}"
    );
    assert!(
        !text.contains("request_id=8 ") && !text.contains("request_id=10 "),
        "the cash reads print nothing: {text}"
    );

    // --reconnect only changes what happens after a disconnect
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_kunlun-cli"))
        .args([
            "--addr",
            &gw.addr.to_string(),
            "--backup-ports",
            "none",
            "--account",
            ACCOUNT,
            "--reconnect",
        ])
        .arg("--ca")
        .arg(&ca_path)
        .arg("--script")
        .arg(&script)
        .args(["--linger-ms", "300"])
        .env("KUNLUN_PASSWORD", PASSWORD)
        .output()
        .await
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(
        text.contains("<< LOGIN ok") && text.contains(">> CANCEL ref=2 order_id=7"),
        "{text}"
    );

    // Nothing listens on --addr: the login goes through the backup port, and the line names it.
    // An item that is not a port is skipped with a warning.
    let backup = gw.addrs[1];
    let short = dir.path().join("short.txt");
    std::fs::write(&short, "status\n").unwrap();
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_kunlun-cli"))
        .args([
            "--addr",
            &format!("127.0.0.1:{}", free_port()),
            "--backup-ports",
            &format!("x,{}", backup.port()),
            "--account",
            ACCOUNT,
        ])
        .arg("--ca")
        .arg(&ca_path)
        .arg("--script")
        .arg(&short)
        .args(["--linger-ms", "100"])
        .env("KUNLUN_PASSWORD", PASSWORD)
        .output()
        .await
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.contains(&format!("== connected to {backup} (TLS)")), "{text}");
    assert!(text.contains("<< LOGIN ok"), "{text}");
    assert!(
        text.contains("warning: --backup-ports: backup port \"x\" is not a port number (1-65535); it is ignored"),
        "{text}"
    );
    assert_eq!(
        gw.listeners.iter().map(|l| l.accepted()).collect::<Vec<_>>()[1],
        1,
        "one connection through the backup listener"
    );

    // Without backup ports the same address cannot be reached: exit code 2.
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_kunlun-cli"))
        .args([
            "--addr",
            &format!("127.0.0.1:{}", free_port()),
            "--backup-ports",
            "none",
            "--account",
            ACCOUNT,
        ])
        .arg("--ca")
        .arg(&ca_path)
        .arg("--script")
        .arg(&short)
        .env("KUNLUN_PASSWORD", PASSWORD)
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));

    // wrong password: exit code 2
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_kunlun-cli"))
        .args([
            "--addr",
            &gw.addr.to_string(),
            "--backup-ports",
            "none",
            "--account",
            ACCOUNT,
        ])
        .arg("--ca")
        .arg(&ca_path)
        .arg("--script")
        .arg(&script)
        .env("KUNLUN_PASSWORD", "wrong")
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(2));

    // neither --ca nor --insecure-dev: refuse to connect
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_kunlun-cli"))
        .args([
            "--addr",
            &gw.addr.to_string(),
            "--backup-ports",
            "none",
            "--account",
            ACCOUNT,
        ])
        .env("KUNLUN_PASSWORD", PASSWORD)
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}
