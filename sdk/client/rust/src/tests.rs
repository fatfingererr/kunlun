//! Client behaviour against an in-memory fake server.
//!
//! The fake server speaks the server side of the frame protocol (`ServerCodec`) over
//! `tokio::io::duplex`; the test dialer hands out one pipe per connection attempt (one round of
//! a real dialer, connected to the target the test names), so every login, disconnect and
//! reconnect is driven step by step by the test.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bytes::Bytes;
use futures::{SinkExt, StreamExt};
use kunlun_common::account_id::FullAccount;
use kunlun_common::data_query::BarsResult;
use kunlun_common::error::RejectCode;
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::{OrdStatus, OrdType, Side, TimeInForce};
use kunlun_common::position::{Amount, Ccy, TargetSnapshot, TargetSource};
use kunlun_common::wire::client::{
    encode_frame, BarItem, BarsResponse, Downstream, ExecReport, Heartbeat, LoginResponse, MarketData, MarketItem,
    MarketNotice, MarketNoticeKind, MarketState, MsgType, Notification, NotificationKind, OrderSnapshot, OrderStatus,
    QueryBody, QueryKind, QueryResponse, Reject, ReplyRecord, ServerCodec, SubscribeResponse,
    TargetAction as WireTargetAction, TargetSet, Upstream, MAX_TARGET_NOTE_LEN,
};
use kunlun_common::wire::ReplaceChange;
use tokio::io::{AsyncWriteExt, DuplexStream};
use tokio::sync::{mpsc, Mutex};
use tokio_util::codec::Framed;

use crate::bars::{BarsEnd, BarsRequest, DEFAULT_MAX_BAR_PAGES};
use crate::client::{Events, NewOrderRequest, TargetRequest};
use crate::config::{ConnectOptions, DedupMode, ReconnectPolicy, TrustAnchor};
use crate::dedup::tests::exec_fix;
use crate::error::ClientError;
use crate::event::{ConnState, DisconnectReason, Event, ExecEvent, ExecSource};
use crate::supervisor::{self, Dial};
use crate::tls::{Dialed, TargetInfo};
use crate::Client;

const WAIT: Duration = Duration::from_secs(5);

fn fa() -> FullAccount {
    "A0010000001".parse().unwrap()
}

/// Dialer that returns the pipes queued by the test, waiting until one is queued, and records
/// the targets marked good.
pub(crate) struct TestDialer {
    rx: Mutex<mpsc::UnboundedReceiver<Result<Dialed<DuplexStream>, ClientError>>>,
    marked: std::sync::Arc<std::sync::Mutex<Vec<usize>>>,
}

impl Dial for TestDialer {
    type Stream = DuplexStream;

    async fn dial(&self) -> Result<Dialed<DuplexStream>, ClientError> {
        match self.rx.lock().await.recv().await {
            Some(r) => r,
            None => Err(ClientError::io(
                std::io::ErrorKind::ConnectionRefused,
                "no test connection queued",
            )),
        }
    }

    fn mark_good(&self, index: usize) {
        self.marked.lock().unwrap().push(index);
    }
}

/// A dialer and the handle that queues connections for it.
pub(crate) fn test_dialer() -> (TestDialer, Connections) {
    let (tx, rx) = mpsc::unbounded_channel();
    let marked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    (
        TestDialer {
            rx: Mutex::new(rx),
            marked: marked.clone(),
        },
        Connections { tx, marked },
    )
}

/// Target `index` of the test dialer: `test:1` is the primary, `test:2` the first backup port, and so on.
pub(crate) fn target(index: usize) -> TargetInfo {
    TargetInfo {
        index,
        addr: format!("test:{}", index + 1),
    }
}

/// Queues connections for a [`TestDialer`].
pub(crate) struct Connections {
    tx: mpsc::UnboundedSender<Result<Dialed<DuplexStream>, ClientError>>,
    marked: std::sync::Arc<std::sync::Mutex<Vec<usize>>>,
}

impl Connections {
    /// Queues one pipe to the primary target and returns its server end.
    pub(crate) fn next(&self) -> FakeServer {
        self.next_on(0)
    }

    /// Queues one pipe to target `index` and returns its server end.
    pub(crate) fn next_on(&self, index: usize) -> FakeServer {
        let (client, server) = tokio::io::duplex(256 * 1024);
        self.tx
            .send(Ok(Dialed {
                stream: client,
                target: target(index),
            }))
            .unwrap();
        FakeServer {
            io: Framed::new(server, ServerCodec),
        }
    }

    /// Makes the next dial attempt (a whole round) fail.
    fn fail(&self, e: ClientError) {
        self.tx.send(Err(e)).unwrap();
    }

    /// The targets marked good so far, in order.
    fn marked(&self) -> Vec<usize> {
        self.marked.lock().unwrap().clone()
    }
}

/// Server end of one connection.
pub(crate) struct FakeServer {
    io: Framed<DuplexStream, ServerCodec>,
}

impl FakeServer {
    /// Next upstream message; panics on timeout or end of stream.
    pub(crate) async fn recv(&mut self) -> Upstream {
        tokio::time::timeout(WAIT, self.io.next())
            .await
            .expect("upstream message within the timeout")
            .expect("stream open")
            .expect("valid upstream")
    }

    /// Next upstream message; `None` once the client has gone.
    #[cfg_attr(not(feature = "blocking"), allow(dead_code))]
    pub(crate) async fn recv_or_end(&mut self) -> Option<Upstream> {
        self.io.next().await.and_then(Result::ok)
    }

    /// Next upstream message other than a heartbeat.
    async fn recv_non_heartbeat(&mut self) -> Upstream {
        loop {
            match self.recv().await {
                Upstream::Heartbeat(_) => continue,
                other => {
                    return other;
                }
            }
        }
    }

    pub(crate) async fn send(&mut self, msg: Downstream) {
        self.io.send(&msg).await.unwrap();
    }

    async fn send_raw(&mut self, msg_type: u8, payload: &[u8]) {
        let frame = encode_frame(msg_type, payload).unwrap();
        self.io.get_mut().write_all(&frame).await.unwrap();
    }

    /// Reads the login and answers it with `accepted` and `code`.
    async fn answer_login(&mut self, session_id: u64, accepted: bool, code: u16) {
        match self.recv().await {
            Upstream::Login(l) => assert_eq!(l.full_account, fa()),
            other => panic!("expected a login, got {other:?}"),
        }
        let text = if accepted { "login ok" } else { "login failed" };
        self.send(Downstream::LoginResponse(LoginResponse {
            accepted,
            reject_code: code,
            full_account: fa(),
            session_id,
            server_time_ms: 1_700_000_000_000,
            text: text.into(),
        }))
        .await;
    }

    pub(crate) async fn accept_login(&mut self, session_id: u64) {
        self.answer_login(session_id, true, 0).await;
    }

    async fn exec(&mut self, reply_seq: u64, msg_seq: u64, poss_dup: bool) {
        self.send(Downstream::ExecReport(ExecReport {
            reply_seq,
            full_account: fa(),
            fix: Bytes::from(exec_fix(msg_seq, poss_dup)),
        }))
        .await;
    }
}

fn options() -> ConnectOptions {
    let mut o = ConnectOptions::new("test:1", TrustAnchor::InsecureDev, fa(), "pw");
    o.login_timeout = Duration::from_secs(2);
    o.heartbeat_interval = Duration::from_secs(30);
    o.request_timeout = Duration::from_secs(2);
    o.reconnect = None;
    o
}

fn fast_reconnect() -> ReconnectPolicy {
    ReconnectPolicy {
        initial_delay: Duration::from_millis(10),
        max_delay: Duration::from_millis(50),
        multiplier: 2.0,
        jitter: 0.0,
        closed_before_login_delay: Duration::from_millis(20),
        max_attempts: None,
    }
}

async fn next_event(events: &mut Events) -> Event {
    tokio::time::timeout(WAIT, events.recv())
        .await
        .expect("event within the timeout")
        .expect("event stream open")
}

async fn disconnect_reason(events: &mut Events) -> DisconnectReason {
    match next_event(events).await {
        Event::Disconnected { reason } => reason,
        other => panic!("expected a disconnect, got {other:?}"),
    }
}

fn exec_of(ev: Event) -> ExecEvent {
    match ev {
        Event::Exec(e) => *e,
        other => panic!("expected an execution report, got {other:?}"),
    }
}

/// Connects through a fresh test dialer whose first connection accepts the login.
async fn connected(opts: ConnectOptions) -> (Client, Events, FakeServer, Connections) {
    let (dialer, conns) = test_dialer();
    let mut server = conns.next();
    let (r, ()) = tokio::join!(supervisor::start(opts, dialer), server.accept_login(77));
    let (client, mut events) = r.unwrap();
    assert!(matches!(
        next_event(&mut events).await,
        Event::LoggedIn {
            session_id: 77,
            reconnect: false,
            ..
        }
    ));
    (client, events, server, conns)
}

async fn login_error(server_side: impl AsyncFnOnce(FakeServer)) -> ClientError {
    let (dialer, conns) = test_dialer();
    let server = conns.next();
    let (r, ()) = tokio::join!(supervisor::start(options(), dialer), server_side(server));
    r.expect_err("login must fail")
}

#[tokio::test]
async fn login_success() {
    let (client, _events, _server, conns) = connected(options()).await;
    assert_eq!(client.session_id(), Some(77));
    assert_eq!(client.state(), ConnState::LoggedIn);
    assert_eq!(client.account(), fa());
    let login = client.last_login().expect("login response kept");
    assert_eq!((login.session_id, login.text.as_str()), (77, "login ok"));
    assert_eq!(client.connected_addr(), Some(target(0)));
    assert_eq!(conns.marked(), [0], "the accepted login marks its target");
}

#[tokio::test]
async fn the_first_login_may_land_on_a_backup_port() {
    let (dialer, conns) = test_dialer();
    let mut server = conns.next_on(1);
    let (r, ()) = tokio::join!(supervisor::start(options(), dialer), server.accept_login(5));
    let (client, mut events) = r.unwrap();
    assert!(matches!(
        next_event(&mut events).await,
        Event::LoggedIn {
            session_id: 5,
            reconnect: false,
            ..
        }
    ));
    assert_eq!(client.connected_addr(), Some(target(1)));
    assert_eq!(conns.marked(), [1]);
}

#[tokio::test]
async fn login_rejected_with_2200_is_not_retryable() {
    let e = login_error(async |mut s: FakeServer| s.answer_login(0, false, 2200).await).await;
    assert!(matches!(&e, ClientError::LoginRejected { code: 2200, .. }), "{e:?}");
    assert!(!e.is_retryable());

    // Refused on a backup port: nothing else is dialed and nothing is marked.
    let (dialer, conns) = test_dialer();
    let mut server = conns.next_on(1);
    let (r, ()) = tokio::join!(
        supervisor::start(options(), dialer),
        server.answer_login(0, false, 2200)
    );
    assert!(matches!(r, Err(ClientError::LoginRejected { code: 2200, .. })));
    assert!(conns.marked().is_empty(), "a refused login marks nothing");
}

#[tokio::test]
async fn reject_before_login_response_is_a_login_rejection() {
    let e = login_error(async |mut s: FakeServer| {
        let _ = s.recv().await;
        s.send(Downstream::Reject(Reject {
            code: 4005,
            ref_msg_type: MsgType::Login.as_u8(),
            client_ref: 0,
            text: "malformed login".into(),
        }))
        .await;
    })
    .await;
    assert!(
        matches!(&e, ClientError::LoginRejected { code: 4005, text } if text == "malformed login"),
        "{e:?}"
    );
}

#[tokio::test]
async fn login_timeout() {
    let (dialer, conns) = test_dialer();
    let mut server = conns.next();
    let mut opts = options();
    opts.login_timeout = Duration::from_millis(100);
    let (r, _) = tokio::join!(supervisor::start(opts, dialer), async {
        let up = server.recv().await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        (server, up)
    });
    let e = r.expect_err("no login response");
    assert!(matches!(e, ClientError::Timeout("login response")), "{e:?}");
    assert!(e.is_retryable());
}

#[tokio::test]
async fn closed_before_login_response_is_retryable_io() {
    let e = login_error(async |mut s: FakeServer| {
        let _ = s.recv().await;
        drop(s);
    })
    .await;
    assert!(
        matches!(&e, ClientError::Io(io) if io.kind() == std::io::ErrorKind::UnexpectedEof),
        "{e:?}"
    );
    assert!(e.is_retryable());
}

#[tokio::test]
async fn ping_measures_the_round_trip() {
    let (client, _events, mut server, _conns) = connected(options()).await;
    let ping = tokio::spawn({
        let c = client.clone();
        async move { c.ping().await }
    });
    assert!(matches!(server.recv().await, Upstream::Heartbeat(_)));
    tokio::time::sleep(Duration::from_millis(30)).await;
    server.send(Downstream::Heartbeat(Heartbeat { ts_ms: 1 })).await;
    let rtt = ping.await.unwrap().unwrap();
    assert!(rtt >= Duration::from_millis(30), "{rtt:?}");
    assert_eq!(client.last_rtt(), Some(rtt));
}

#[tokio::test]
async fn heartbeat_is_sent_when_idle() {
    let mut opts = options();
    opts.heartbeat_interval = Duration::from_millis(100);
    let (client, _events, mut server, _conns) = connected(opts).await;
    let started = std::time::Instant::now();
    assert!(matches!(server.recv().await, Upstream::Heartbeat(_)));
    assert!(started.elapsed() >= Duration::from_millis(50));
    server.send(Downstream::Heartbeat(Heartbeat { ts_ms: 1 })).await;
    assert!(matches!(server.recv().await, Upstream::Heartbeat(_)));
    assert!(client.last_rtt().is_some());
}

#[tokio::test]
async fn heartbeat_timeout_disconnects() {
    let mut opts = options();
    opts.heartbeat_interval = Duration::from_millis(50);
    let (client, mut events, mut server, _conns) = connected(opts).await;
    // The server keeps reading but never answers
    let reader = tokio::spawn(async move { while server.io.next().await.is_some() {} });
    assert_eq!(disconnect_reason(&mut events).await, DisconnectReason::HeartbeatTimeout);
    assert!(matches!(next_event(&mut events).await, Event::Closed { error: None }));
    assert!(events.recv().await.is_none());
    assert_eq!(client.state(), ConnState::Closed);
    reader.abort();
}

fn snapshot(order_id: u64) -> OrderSnapshot {
    OrderSnapshot {
        order_id,
        client_order_id: format!("N{order_id:011}"),
        market: Market::CnA,
        symbol: "600519".into(),
        side: Side::Sell,
        ord_type: OrdType::Limit,
        tif: TimeInForce::Day,
        price: Price::new(168_800, 2).unwrap(),
        qty: 100,
        cum_qty: 0,
        leaves_qty: 100,
        ord_status: OrdStatus::New,
        updated_us: 1,
        avg_px: None,
    }
}

fn status(order_id: u64) -> OrderStatus {
    OrderStatus {
        full_account: fa(),
        order_id,
        client_order_id: format!("N{order_id:011}"),
        client_ref: 0,
        ord_status: OrdStatus::New,
        reject_code: 0,
        ts_us: 1,
        text: String::new(),
    }
}

#[tokio::test]
async fn multi_part_query_is_assembled() {
    let (client, mut events, mut server, _conns) = connected(options()).await;
    let query = tokio::spawn({
        let c = client.clone();
        async move { c.query(QueryKind::Orders).await }
    });
    let Upstream::Query(q) = server.recv_non_heartbeat().await else {
        panic!("expected a query");
    };
    assert_eq!(q.kind, QueryKind::Orders);
    let body = |ids: &[u64]| QueryBody::Orders(ids.iter().map(|&i| snapshot(i)).collect());
    server
        .send(Downstream::QueryResponse(QueryResponse {
            request_id: q.request_id,
            is_last: false,
            status: 0,
            body: body(&[1, 2]),
        }))
        .await;
    server.send(Downstream::OrderStatus(status(9))).await;
    server
        .send(Downstream::QueryResponse(QueryResponse {
            request_id: q.request_id,
            is_last: true,
            status: 0,
            body: body(&[3]),
        }))
        .await;
    let r = query.await.unwrap().unwrap();
    assert_eq!(r.parts, 2);
    assert!(r.is_ok());
    assert_eq!(r.orders.iter().map(|o| o.order_id).collect::<Vec<_>>(), vec![1, 2, 3]);
    assert!(matches!(next_event(&mut events).await, Event::OrderStatus(s) if s.order_id == 9));

    // Detached query: the result arrives as an event
    let id = client.submit_query(QueryKind::RepliesSinceSeq(5)).unwrap();
    let Upstream::Query(q) = server.recv_non_heartbeat().await else {
        panic!("expected a query");
    };
    assert_eq!((q.request_id, q.kind), (id, QueryKind::RepliesSinceSeq(5)));
    let rec = ReplyRecord {
        reply_seq: 6,
        ts_us: 1,
        fix: Bytes::from(exec_fix(1, false)),
    };
    server
        .send(Downstream::QueryResponse(QueryResponse {
            request_id: id,
            is_last: true,
            status: 0,
            body: QueryBody::Replies(vec![rec]),
        }))
        .await;
    match next_event(&mut events).await {
        Event::QueryResult {
            request_id,
            result: Ok(r),
        } => {
            assert_eq!(request_id, id);
            assert_eq!(r.replies.len(), 1);
        }
        other => panic!("expected a query result, got {other:?}"),
    }
}

#[tokio::test]
async fn position_queries_are_assembled_with_typed_rows() {
    use kunlun_common::position::{Amount, Ccy, MarkKind, OrderPnlSnapshot, PnlAmounts, PositionSnapshot, TradeClass};
    let (client, _events, mut server, _conns) = connected(options()).await;
    let query = tokio::spawn({
        let c = client.clone();
        async move { c.query(QueryKind::Positions).await }
    });
    let Upstream::Query(q) = server.recv_non_heartbeat().await else {
        panic!("expected a query");
    };
    assert_eq!(q.kind, QueryKind::Positions);
    let row = |symbol: &str| PositionSnapshot {
        market: Market::CnA,
        symbol: symbol.into(),
        trade_class: TradeClass::Cash,
        ccy: Ccy::CNY,
        trading_day: 20261030,
        q_open: 0,
        qty: 100,
        lots: 1,
        cost: "170170".parse().unwrap(),
        avg_cost: Some(Price::new(17_017_000, 4).unwrap()),
        avg_px: Some(Price::new(17_000_000, 4).unwrap()),
        mark: Some(Price::new(171_000, 2).unwrap()),
        mark_kind: MarkKind::LastTrade,
        mark_ts_us: 1,
        mark_stale: false,
        prev_close: None,
        fifo_rev: 0,
        figures: PnlAmounts {
            realized: "659".parse().unwrap(),
            unrealized: "830".parse().unwrap(),
            ..PnlAmounts::default()
        },
    };
    server
        .send(Downstream::QueryResponse(QueryResponse {
            request_id: q.request_id,
            is_last: false,
            status: 0,
            body: QueryBody::Positions(vec![row("600519")]),
        }))
        .await;
    server
        .send(Downstream::QueryResponse(QueryResponse {
            request_id: q.request_id,
            is_last: true,
            status: 0,
            body: QueryBody::Positions(vec![row("000001")]),
        }))
        .await;
    let r = query.await.unwrap().unwrap();
    assert!(r.is_ok());
    assert_eq!(r.parts, 2);
    assert_eq!(
        r.positions.iter().map(|p| p.symbol.as_str()).collect::<Vec<_>>(),
        vec!["600519", "000001"]
    );
    assert_eq!(
        r.positions[0].figures.realized + r.positions[0].figures.unrealized,
        "1489".parse::<Amount>().unwrap()
    );

    // An error status of the position service is a result, not an error.
    let query = tokio::spawn({
        let c = client.clone();
        async move { c.query(QueryKind::OrderPnls(9)).await }
    });
    let Upstream::Query(q) = server.recv_non_heartbeat().await else {
        panic!("expected a query");
    };
    assert_eq!(q.kind, QueryKind::OrderPnls(9));
    server
        .send(Downstream::QueryResponse(QueryResponse {
            request_id: q.request_id,
            is_last: true,
            status: 6003,
            body: QueryBody::Empty,
        }))
        .await;
    let r = query.await.unwrap().unwrap();
    assert_eq!((r.status, r.order_pnls), (6003, Vec::<OrderPnlSnapshot>::new()));
}

#[tokio::test]
async fn the_risk_plan_is_assembled_and_its_change_is_notified() {
    use kunlun_common::risk::{
        LevelBound, LimitInput, QtyUnit, RiskChanged, RiskMode, RiskPlan, RiskPlanHeader, RiskPlanMarket, RiskPlanPool,
        RiskPlanSymbol, SettingSource,
    };
    let (client, mut events, mut server, _conns) = connected(options()).await;
    let symbol = |i: usize| RiskPlanSymbol {
        market: Market::CnA,
        mode: RiskMode::Shadow,
        symbol: format!("{:06}", i),
        qty_unit: QtyUnit::Shares,
        base_qty: 1_000,
        lower: 500,
        upper: 1_500,
        lower_input: LevelBound::DEFAULT_LOWER,
        upper_input: LevelBound::Qty { qty: 1_500 },
        qty_now: 1_200,
        working_buy: 100,
        working_sell: 0,
        sellable: Some(1_000),
        source: SettingSource::Manager,
        set_us: 1,
    };
    let plan = RiskPlan {
        header: RiskPlanHeader {
            day: Some("2026-11-10".parse().unwrap()),
            ready: true,
            synced_us: 2,
            version: 3,
        },
        markets: vec![RiskPlanMarket {
            market: Market::CnA,
            mode: RiskMode::Shadow,
            ready: true,
        }],
        pools: vec![RiskPlanPool {
            ccy: Ccy::CNY,
            base_cash: Amount::from_units(1_000_000),
            adj_margin: Amount::ZERO,
            adj_funding: Amount::ZERO,
            limit_input: LimitInput::DEFAULT,
            limit: Amount::from_units(1_000_000),
            used: Amount::from_units(120_000),
            remaining: Amount::from_units(880_000),
            source: SettingSource::Default,
            set_us: 0,
            clamped: false,
            markets: vec![Market::CnA],
        }],
        symbols: (1..=1_200).map(symbol).collect(),
    };
    let query = tokio::spawn({
        let c = client.clone();
        async move { c.risk_plan().await }
    });
    let Upstream::Query(q) = server.recv_non_heartbeat().await else {
        panic!("expected a query");
    };
    assert_eq!(q.kind, QueryKind::RiskPlan);
    let parts = plan.clone().answer(q.request_id);
    let n = parts.len();
    assert!(n > 1, "a long plan takes several frames");
    for p in parts {
        server.send(Downstream::QueryResponse(p)).await;
    }
    let r = query.await.unwrap().unwrap();
    assert_eq!((r.kind, r.status, r.parts as usize), (QueryKind::RiskPlan, 0, n));
    let got = r.risk_plan.expect("a plan");
    assert_eq!(got, plan);
    assert_eq!(
        got.symbol(Market::CnA, "000007").map(|s| (s.buyable(), s.can_sell())),
        Some((200, 700))
    );
    assert_eq!(
        (got.market(Market::CnA).map(|m| m.mode), got.market(Market::Fx)),
        (Some(RiskMode::Shadow), None)
    );

    // A server without risk control answers 4004 and no plan.
    let id = client.submit_query(QueryKind::RiskPlan).unwrap();
    let Upstream::Query(q) = server.recv_non_heartbeat().await else {
        panic!("expected a query");
    };
    assert_eq!(q.request_id, id);
    server
        .send(Downstream::QueryResponse(QueryResponse {
            request_id: id,
            is_last: true,
            status: 4004,
            body: QueryBody::Empty,
        }))
        .await;
    match next_event(&mut events).await {
        Event::QueryResult { result: Ok(r), .. } => {
            assert_eq!((r.kind, r.status, r.risk_plan), (QueryKind::RiskPlan, 4004, None))
        }
        other => panic!("expected a query result, got {other:?}"),
    }

    // The notification that the plan changed names the day and version.
    let changed = RiskChanged {
        day: "2026-11-10".parse().unwrap(),
        version: 4,
    };
    server.send(Downstream::Notification(changed.notification(5))).await;
    match next_event(&mut events).await {
        Event::Notification(n) => {
            assert!(crate::is_risk_changed(&n));
            assert_eq!(crate::risk_changed(&n), Some(changed));
        }
        other => panic!("expected a notification, got {other:?}"),
    }
    assert_eq!(client.state(), ConnState::LoggedIn);
}

#[tokio::test]
async fn the_tasks_are_assembled_and_their_change_is_notified() {
    use kunlun_common::task::{Goal, GoalCmp, TaskChanged, TaskEntry, TaskGoals, TaskStatus, Tasks, TasksHeader};
    let (client, mut events, mut server, _conns) = connected(options()).await;
    let entry = |i: u64| TaskEntry {
        task_id: i,
        rev: 1,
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
        note: Some("分三天建仓，避开午盘".repeat(6)),
        status: if i.is_multiple_of(2) {
            TaskStatus::InProgress
        } else {
            TaskStatus::Achieved
        },
        status_rev: 1,
        judged_from: "2026-11-12".parse().unwrap(),
        assigned_us: 1,
        ended_us: None,
        created_by: "mgr_a001".into(),
        last_eval: None,
    };
    let tasks = Tasks {
        header: TasksHeader {
            generation: 41,
            published_us: 2,
            last_eval_day: None,
        },
        entries: (1..=200).map(entry).collect(),
    };
    let query = tokio::spawn({
        let c = client.clone();
        async move { c.tasks().await }
    });
    let Upstream::Query(q) = server.recv_non_heartbeat().await else {
        panic!("expected a query");
    };
    assert_eq!(q.kind, QueryKind::Tasks);
    let parts = tasks.clone().answer(q.request_id);
    let n = parts.len();
    assert!(n > 1, "many tasks take several frames");
    for p in parts {
        server.send(Downstream::QueryResponse(p)).await;
    }
    let r = query.await.unwrap().unwrap();
    assert_eq!((r.kind, r.status, r.parts as usize), (QueryKind::Tasks, 0, n));
    let got = r.tasks.expect("the tasks");
    assert_eq!(*got, tasks);
    assert_eq!(got.entry(7).map(|e| e.status), Some(TaskStatus::Achieved));

    // A server that does not serve tasks answers 4004 and no tasks.
    let id = client.submit_query(QueryKind::Tasks).unwrap();
    let Upstream::Query(q) = server.recv_non_heartbeat().await else {
        panic!("expected a query");
    };
    assert_eq!(q.request_id, id);
    server
        .send(Downstream::QueryResponse(QueryResponse {
            request_id: id,
            is_last: true,
            status: 4004,
            body: QueryBody::Empty,
        }))
        .await;
    match next_event(&mut events).await {
        Event::QueryResult { result: Ok(r), .. } => {
            assert_eq!((r.kind, r.status, r.tasks.is_none()), (QueryKind::Tasks, 4004, true));
            assert!(crate::tasks_not_available(&r));
        }
        other => panic!("expected a query result, got {other:?}"),
    }

    // The notification that the tasks changed names the view and the tasks.
    let changed = TaskChanged {
        generation: 42,
        ids: vec![3, 8],
    };
    server.send(Downstream::Notification(changed.notification(5))).await;
    match next_event(&mut events).await {
        Event::Notification(n) => {
            assert!(crate::is_task_changed(&n) && !crate::is_risk_changed(&n));
            assert_eq!(crate::task_changed(&n), Some(changed.clone()));
            assert!(
                !crate::tasks_cover_change(&got, &changed),
                "the answer read before the view is older"
            );
        }
        other => panic!("expected a notification, got {other:?}"),
    }
    assert_eq!(client.state(), ConnState::LoggedIn);
}

#[tokio::test]
async fn query_times_out() {
    let mut opts = options();
    opts.request_timeout = Duration::from_millis(100);
    let (client, _events, mut server, _conns) = connected(opts).await;
    let q = tokio::spawn({
        let c = client.clone();
        async move { c.query(QueryKind::Order(5)).await }
    });
    let _ = server.recv_non_heartbeat().await;
    assert!(matches!(q.await.unwrap(), Err(ClientError::Timeout("query response"))));
}

#[tokio::test]
async fn undecodable_downstream_frames_keep_the_connection() {
    let (client, mut events, mut server, _conns) = connected(options()).await;
    server.send_raw(0x99, b"future message").await;
    match next_event(&mut events).await {
        Event::UndecodableFrame { msg_type, error } => {
            assert_eq!(msg_type, 0x99);
            assert!(error.contains("unknown message type"), "{error}");
        }
        other => panic!("expected an undecodable frame, got {other:?}"),
    }
    // A known type with an invalid field (market 7)
    let mut payload = Downstream::Notification(Notification {
        kind: 2,
        market: None,
        ts_ms: 1,
        text: String::new(),
    })
    .encode_payload()
    .unwrap();
    payload[2] = 7;
    server.send_raw(MsgType::Notification.as_u8(), &payload).await;
    assert!(matches!(
        next_event(&mut events).await,
        Event::UndecodableFrame { msg_type: 0x94, .. }
    ));
    // An execution report whose FIX body is malformed
    server
        .send(Downstream::ExecReport(ExecReport {
            reply_seq: 4,
            full_account: fa(),
            fix: Bytes::from_static(b"35=8"),
        }))
        .await;
    assert!(matches!(
        next_event(&mut events).await,
        Event::UndecodableFrame { msg_type: 0x90, .. }
    ));
    // Still connected
    server
        .send(Downstream::Notification(Notification {
            kind: NotificationKind::MarketHalted as u16,
            market: Some(Market::CnA),
            ts_ms: 1,
            text: "market halted".into(),
        }))
        .await;
    assert!(matches!(next_event(&mut events).await, Event::Notification(n) if n.market == Some(Market::CnA)));
    assert_eq!(client.state(), ConnState::LoggedIn);
    assert_eq!(client.max_reply_seq(), Some(4));
}

#[tokio::test]
async fn dedup_drop_mode_skips_duplicates() {
    let (client, mut events, mut server, _conns) = connected(options()).await;
    server.exec(1, 7, false).await;
    server.exec(2, 7, true).await;
    server.exec(3, 8, false).await;
    let a = exec_of(next_event(&mut events).await);
    assert_eq!(
        (a.reply_seq, a.duplicate, a.poss_resend, a.source),
        (1, false, false, ExecSource::Live)
    );
    assert_eq!(a.trading_day, 20_261_029);
    let b = exec_of(next_event(&mut events).await);
    assert_eq!((b.reply_seq, b.duplicate), (3, false));
    assert_eq!(client.max_reply_seq(), Some(3));
}

#[tokio::test]
async fn dedup_flag_mode_marks_duplicates() {
    let mut opts = options();
    opts.dedup = DedupMode::Flag;
    let (_client, mut events, mut server, _conns) = connected(opts).await;
    server.exec(1, 7, false).await;
    server.exec(2, 7, true).await;
    server.exec(3, 8, true).await;
    assert!(!exec_of(next_event(&mut events).await).duplicate);
    let b = exec_of(next_event(&mut events).await);
    assert_eq!((b.reply_seq, b.duplicate, b.poss_resend), (2, true, true));
    // A resend whose original was never seen is new
    let c = exec_of(next_event(&mut events).await);
    assert_eq!((c.reply_seq, c.duplicate, c.poss_resend), (3, false, true));
}

#[tokio::test]
async fn sends_are_validated_locally_and_written_in_order() {
    let (client, _events, mut server, _conns) = connected(options()).await;
    let bad = NewOrderRequest::limit(Market::Fx, "EURUSD", Side::Buy, Price::new(108_345, 5).unwrap(), 0);
    assert!(matches!(client.new_order(bad), Err(ClientError::Wire(_))));
    assert!(matches!(
        client.replace(1, ReplaceChange::Qty(0)),
        Err(ClientError::Wire(_))
    ));
    assert!(matches!(client.cancel(0), Err(ClientError::Wire(_))));
    assert!(matches!(
        client.replace(0, ReplaceChange::Qty(5)),
        Err(ClientError::Wire(_))
    ));

    let nr = client
        .new_order(NewOrderRequest::market_order(None, "600519", Side::Sell, 100).with_tif(TimeInForce::Ioc))
        .unwrap();
    let cx = client.cancel(5).unwrap();
    let rp = client
        .replace(5, ReplaceChange::Price(Price::new(1_690, 0).unwrap()))
        .unwrap();
    assert!(
        nr != 0 && nr < cx && cx < rp,
        "client_ref increases per request: {nr} {cx} {rp}"
    );
    match server.recv_non_heartbeat().await {
        Upstream::NewOrder(o) => {
            assert_eq!(o.client_ref, nr);
            assert_eq!(
                (o.ord_type, o.tif, o.price, o.market),
                (OrdType::Market, TimeInForce::Ioc, Price::ZERO, None)
            );
        }
        other => panic!("expected a new order, got {other:?}"),
    }
    assert!(matches!(server.recv_non_heartbeat().await, Upstream::Cancel(c) if c.client_ref == cx && c.order_id == 5));
    assert!(matches!(server.recv_non_heartbeat().await, Upstream::Replace(r) if r.client_ref == rp && r.order_id == 5));
}

#[tokio::test]
async fn close_flushes_queued_frames_and_ends_the_stream() {
    let (client, mut events, mut server, _conns) = connected(options()).await;
    let r = client
        .new_order(NewOrderRequest::limit(
            Market::Fx,
            "EURUSD",
            Side::Buy,
            Price::new(108_345, 5).unwrap(),
            1_000,
        ))
        .unwrap();
    client.close().await;
    assert!(matches!(server.recv_non_heartbeat().await, Upstream::NewOrder(o) if o.client_ref == r));
    assert_eq!(disconnect_reason(&mut events).await, DisconnectReason::ClientClosed);
    assert!(matches!(next_event(&mut events).await, Event::Closed { error: None }));
    assert!(events.recv().await.is_none());
    assert!(matches!(
        client.new_order(NewOrderRequest::market_order(Market::Fx, "EURUSD", Side::Buy, 1)),
        Err(ClientError::Closed)
    ));
}

#[tokio::test]
async fn service_shutdown_notice_names_the_disconnect() {
    let (_client, mut events, mut server, _conns) = connected(options()).await;
    server
        .send(Downstream::Notification(Notification {
            kind: NotificationKind::ServiceShutdown as u16,
            market: None,
            ts_ms: 1,
            text: "service is shutting down".into(),
        }))
        .await;
    assert!(matches!(next_event(&mut events).await, Event::Notification(_)));
    drop(server);
    assert_eq!(disconnect_reason(&mut events).await, DisconnectReason::ServiceShutdown);
}

#[tokio::test]
async fn reconnect_backfills_without_loss_or_duplicates() {
    let mut opts = options();
    opts.reconnect = Some(fast_reconnect());
    let (client, mut events, mut server, conns) = connected(opts).await;
    server.exec(10, 1, false).await;
    assert_eq!(exec_of(next_event(&mut events).await).reply_seq, 10);

    // Queue the next connection before the server goes away
    let mut server2 = conns.next();
    drop(server);
    assert_eq!(disconnect_reason(&mut events).await, DisconnectReason::ServerClosed);
    assert!(matches!(
        next_event(&mut events).await,
        Event::Reconnecting {
            attempt: 1,
            last_error: None,
            ..
        }
    ));
    server2.accept_login(78).await;
    assert!(matches!(
        next_event(&mut events).await,
        Event::LoggedIn {
            session_id: 78,
            reconnect: true,
            ..
        }
    ));
    let Upstream::Query(q) = server2.recv_non_heartbeat().await else {
        panic!("expected the backfill query");
    };
    assert_eq!(q.kind, QueryKind::RepliesSinceSeq(10));
    let rec = |reply_seq, msg_seq, dup| ReplyRecord {
        reply_seq,
        ts_us: 1,
        fix: Bytes::from(exec_fix(msg_seq, dup)),
    };
    // Part 1: the report already seen (resent) and a missed one; part 2: another missed one
    server2
        .send(Downstream::QueryResponse(QueryResponse {
            request_id: q.request_id,
            is_last: false,
            status: 0,
            body: QueryBody::Replies(vec![rec(11, 1, true), rec(12, 2, false)]),
        }))
        .await;
    // A live report in between, also missed by nobody else
    server2.exec(14, 4, false).await;
    server2
        .send(Downstream::QueryResponse(QueryResponse {
            request_id: q.request_id,
            is_last: true,
            status: 0,
            body: QueryBody::Replies(vec![rec(13, 3, false), rec(14, 4, false)]),
        }))
        .await;

    let b = exec_of(next_event(&mut events).await);
    assert_eq!((b.reply_seq, b.source), (12, ExecSource::Backfill));
    assert_eq!(exec_of(next_event(&mut events).await).source, ExecSource::Live);
    let c = exec_of(next_event(&mut events).await);
    assert_eq!((c.reply_seq, c.source), (13, ExecSource::Backfill));
    assert!(matches!(
        next_event(&mut events).await,
        Event::BackfillDone {
            since_reply_seq: 10,
            replayed: 2
        }
    ));
    assert_eq!(client.max_reply_seq(), Some(14));
    assert_eq!(client.session_id(), Some(78));
}

#[tokio::test]
async fn interrupted_backfill_is_retried_from_the_same_point() {
    let mut opts = options();
    opts.reconnect = Some(fast_reconnect());
    let (_client, mut events, mut server, conns) = connected(opts).await;
    server.exec(10, 1, false).await;
    let _ = next_event(&mut events).await;
    let mut server2 = conns.next();
    drop(server);
    server2.accept_login(78).await;
    let Upstream::Query(q) = server2.recv_non_heartbeat().await else {
        panic!("expected the backfill query");
    };
    assert_eq!(q.kind, QueryKind::RepliesSinceSeq(10));
    // A live report raises the highest reply_seq, then the connection drops mid-backfill
    server2.exec(50, 5, false).await;
    let mut server3 = conns.next();
    drop(server2);
    server3.accept_login(79).await;
    let Upstream::Query(q) = server3.recv_non_heartbeat().await else {
        panic!("expected the backfill query");
    };
    assert_eq!(q.kind, QueryKind::RepliesSinceSeq(10));
}

#[tokio::test]
async fn non_retryable_rejection_stops_reconnecting() {
    let mut opts = options();
    opts.reconnect = Some(fast_reconnect());
    let (client, mut events, server, conns) = connected(opts).await;
    conns.fail(ClientError::io(std::io::ErrorKind::ConnectionRefused, "refused"));
    let mut retryable = conns.next();
    let mut fatal = conns.next();
    drop(server);
    assert_eq!(disconnect_reason(&mut events).await, DisconnectReason::ServerClosed);
    assert!(matches!(
        next_event(&mut events).await,
        Event::Reconnecting { attempt: 1, .. }
    ));
    // Sends fail while disconnected; nothing is buffered
    assert!(matches!(
        client.new_order(NewOrderRequest::market_order(Market::Fx, "EURUSD", Side::Buy, 1)),
        Err(ClientError::Closed)
    ));
    assert!(matches!(
        next_event(&mut events).await,
        Event::Reconnecting {
            attempt: 2,
            last_error: Some(ClientError::Io(_)),
            ..
        }
    ));
    retryable.answer_login(0, false, 6003).await;
    assert!(matches!(
        next_event(&mut events).await,
        Event::Reconnecting {
            attempt: 3,
            last_error: Some(ClientError::LoginRejected { code: 6003, .. }),
            ..
        }
    ));
    fatal.answer_login(0, false, 2200).await;
    assert!(matches!(
        next_event(&mut events).await,
        Event::Closed {
            error: Some(ClientError::LoginRejected { code: 2200, .. })
        }
    ));
    assert!(events.recv().await.is_none());
    assert_eq!(client.state(), ConnState::Closed);
}

#[tokio::test]
async fn one_reconnect_attempt_per_round_and_the_address_follows_each_login() {
    let mut opts = options();
    opts.reconnect = Some(fast_reconnect());
    let (client, mut events, server, conns) = connected(opts).await;
    assert_eq!(client.connected_addr(), Some(target(0)));
    // A round in which every target failed, then a round that reached the second backup port.
    conns.fail(ClientError::io(std::io::ErrorKind::ConnectionRefused, "refused"));
    let mut backup = conns.next_on(2);
    drop(server);
    assert_eq!(disconnect_reason(&mut events).await, DisconnectReason::ServerClosed);
    assert_eq!(client.connected_addr(), None, "no address while not logged in");
    assert!(matches!(
        next_event(&mut events).await,
        Event::Reconnecting {
            attempt: 1,
            last_error: None,
            ..
        }
    ));
    assert!(matches!(
        next_event(&mut events).await,
        Event::Reconnecting {
            attempt: 2,
            last_error: Some(ClientError::Io(_)),
            ..
        }
    ));
    backup.accept_login(78).await;
    assert!(matches!(
        next_event(&mut events).await,
        Event::LoggedIn {
            session_id: 78,
            reconnect: true,
            ..
        }
    ));
    assert_eq!(client.connected_addr(), Some(target(2)));
    assert_eq!(
        conns.marked(),
        [0, 2],
        "the next round starts at the second backup port"
    );

    // Lost again: the next login is on the primary.
    let mut primary = conns.next_on(0);
    drop(backup);
    assert_eq!(disconnect_reason(&mut events).await, DisconnectReason::ServerClosed);
    assert!(matches!(
        next_event(&mut events).await,
        Event::Reconnecting { attempt: 1, .. }
    ));
    primary.accept_login(79).await;
    assert!(matches!(
        next_event(&mut events).await,
        Event::LoggedIn {
            session_id: 79,
            reconnect: true,
            ..
        }
    ));
    assert_eq!(client.connected_addr(), Some(target(0)));
    assert_eq!(conns.marked(), [0, 2, 0]);
}

#[tokio::test]
async fn a_login_refused_on_a_backup_port_stops_there() {
    let mut opts = options();
    opts.reconnect = Some(fast_reconnect());
    let (client, mut events, server, conns) = connected(opts).await;
    let mut refused = conns.next_on(1);
    drop(server);
    assert_eq!(disconnect_reason(&mut events).await, DisconnectReason::ServerClosed);
    assert!(matches!(
        next_event(&mut events).await,
        Event::Reconnecting { attempt: 1, .. }
    ));
    refused.answer_login(0, false, 2201).await;
    assert!(matches!(
        next_event(&mut events).await,
        Event::Closed {
            error: Some(ClientError::LoginRejected { code: 2201, .. })
        }
    ));
    assert!(events.recv().await.is_none());
    assert_eq!(conns.marked(), [0], "the refusing target is not marked");
    assert_eq!(client.connected_addr(), None);
}

#[tokio::test]
async fn reconnect_disabled_ends_after_the_disconnect() {
    let (client, mut events, server, _conns) = connected(options()).await;
    drop(server);
    assert_eq!(disconnect_reason(&mut events).await, DisconnectReason::ServerClosed);
    assert!(matches!(next_event(&mut events).await, Event::Closed { error: None }));
    assert!(events.recv().await.is_none());
    assert_eq!(client.state(), ConnState::Closed);
    assert!(matches!(client.ping().await, Err(ClientError::Closed)));
}

#[tokio::test]
async fn pending_queries_fail_when_the_connection_drops() {
    let (client, mut events, mut server, _conns) = connected(options()).await;
    let waiting = tokio::spawn({
        let c = client.clone();
        async move { c.query(QueryKind::Orders).await }
    });
    let _ = server.recv_non_heartbeat().await;
    let id = client.submit_query(QueryKind::Orders).unwrap();
    let _ = server.recv_non_heartbeat().await;
    drop(server);
    assert!(matches!(waiting.await.unwrap(), Err(ClientError::Closed)));
    let mut saw_result = false;
    while let Some(ev) = events.recv().await {
        if let Event::QueryResult {
            request_id,
            result: Err(ClientError::Closed),
        } = ev
        {
            assert_eq!(request_id, id);
            saw_result = true;
        }
    }
    assert!(saw_result);
}

#[tokio::test]
async fn dropping_every_handle_closes_the_connection() {
    let (client, mut events, mut server, _conns) = connected(options()).await;
    drop(client);
    assert_eq!(disconnect_reason(&mut events).await, DisconnectReason::ClientClosed);
    assert!(matches!(next_event(&mut events).await, Event::Closed { error: None }));
    assert!(tokio::time::timeout(WAIT, server.io.next()).await.unwrap().is_none());
}

// ---------------------------------------------------------------------------
// Market data
// ---------------------------------------------------------------------------

fn item(s: &str) -> MarketItem {
    MarketItem::new(Market::CnA, s)
}

fn market_data(symbol: &str, close: i64) -> Downstream {
    let p = Price::new(close, 2).unwrap();
    Downstream::MarketData(MarketData {
        market: Market::CnA,
        symbol: symbol.into(),
        trading_day: 20261102,
        period_s: 300,
        bar_end_us: 1_793_584_800_000_000,
        open: p,
        high: p,
        low: p,
        close: p,
        volume: 100,
        is_final: true,
        prev_close: None,
        fresh_until_us: 1_793_585_100_000_000,
        state: MarketState::Open.as_u8(),
    })
}

fn answer(request_id: u32, active: &[&str]) -> Downstream {
    Downstream::SubscribeResponse(SubscribeResponse {
        request_id,
        status: 0,
        active: active.iter().map(|s| item(s)).collect(),
        rejected: vec![],
    })
}

#[tokio::test]
async fn market_subscriptions_are_answered_and_sent_again_after_a_reconnect() {
    let mut opts = options();
    opts.reconnect = Some(fast_reconnect());
    let (client, mut events, mut server, conns) = connected(opts).await;
    let id = client.subscribe_market(&[item("600519"), item("000001")]).unwrap();
    match server.recv_non_heartbeat().await {
        Upstream::MarketSubscribe(m) => assert_eq!(
            (m.request_id, m.replace, m.items),
            (id, false, vec![item("600519"), item("000001")])
        ),
        other => panic!("expected a subscribe, got {other:?}"),
    }
    server.send(answer(id, &["000001", "600519"])).await;
    assert!(matches!(next_event(&mut events).await, Event::SubscribeResult(r) if r.request_id == id && r.status == 0));
    assert_eq!(client.market_active(), vec![item("000001"), item("600519")]);
    // Values of symbols outside the desired set are not delivered.
    server.send(market_data("300750", 21_000)).await;
    server.send(market_data("600519", 170_000)).await;
    assert!(
        matches!(next_event(&mut events).await, Event::MarketData(d) if d.symbol == "600519" && d.close == Price::new(170_000, 2).unwrap())
    );
    let n = MarketNotice {
        market: Some(Market::CnA),
        kind: MarketNoticeKind::MarketState.as_u8(),
        state: MarketState::Break.as_u8(),
        symbol: String::new(),
        until_us: 5,
        text: String::new(),
    };
    server.send(Downstream::MarketNotice(n.clone())).await;
    assert!(matches!(next_event(&mut events).await, Event::MarketNotice(x) if x == n));
    let id = client.unsubscribe_market(&[item("000001")]).unwrap();
    match server.recv_non_heartbeat().await {
        Upstream::MarketUnsubscribe(m) => assert_eq!((m.request_id, m.all, m.items), (id, false, vec![item("000001")])),
        other => panic!("expected an unsubscribe, got {other:?}"),
    }
    assert_eq!(client.market_subscriptions(), vec![item("600519")]);

    // A new connection has no subscription: the SDK sends the desired set after the backfill.
    let mut server2 = conns.next();
    drop(server);
    assert_eq!(disconnect_reason(&mut events).await, DisconnectReason::ServerClosed);
    assert!(client.market_active().is_empty());
    server2.accept_login(78).await;
    let Upstream::Query(q) = server2.recv_non_heartbeat().await else {
        panic!("expected the backfill query first");
    };
    assert!(matches!(q.kind, QueryKind::RepliesSinceSeq(_)));
    let again = match server2.recv_non_heartbeat().await {
        Upstream::MarketSubscribe(m) => {
            assert_eq!((m.replace, m.items), (true, vec![item("600519")]));
            m.request_id
        }
        other => panic!("expected the re-subscription, got {other:?}"),
    };
    server2.send(answer(again, &["600519"])).await;
    loop {
        match next_event(&mut events).await {
            Event::SubscribeResult(r) => {
                assert_eq!((r.request_id, r.status), (again, 0));
                break;
            }
            Event::Reconnecting { .. } | Event::LoggedIn { .. } => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(client.market_active(), vec![item("600519")]);
}

#[tokio::test]
async fn changes_while_offline_are_sent_at_the_next_login() {
    let mut opts = options();
    opts.reconnect = Some(fast_reconnect());
    let (client, mut events, server, conns) = connected(opts).await;
    drop(server);
    assert_eq!(disconnect_reason(&mut events).await, DisconnectReason::ServerClosed);
    assert!(matches!(
        client.subscribe_market(&[item("600519")]),
        Err(ClientError::Closed)
    ));
    assert!(matches!(
        client.replace_market_subscriptions(&[item("000001"), item("300750")]),
        Err(ClientError::Closed)
    ));
    assert_eq!(
        client.market_subscriptions(),
        vec![item("000001"), item("300750")],
        "the desired set changed anyway"
    );
    // Invalid requests change nothing.
    assert!(matches!(
        client.subscribe_market(&[item("TOO-LONG-SYMBOL-NAME")]),
        Err(ClientError::Wire(_))
    ));
    let many: Vec<MarketItem> = (0..51).map(|i| item(&format!("{:06}", 600_000 + i))).collect();
    assert!(matches!(client.subscribe_market(&many), Err(ClientError::Wire(_))));
    assert_eq!(client.market_subscriptions().len(), 2);
    let mut server2 = conns.next();
    server2.accept_login(80).await;
    let _backfill = server2.recv_non_heartbeat().await;
    match server2.recv_non_heartbeat().await {
        Upstream::MarketSubscribe(m) => assert_eq!((m.replace, m.items), (true, vec![item("000001"), item("300750")])),
        other => panic!("expected the re-subscription, got {other:?}"),
    }
    // Unsubscribing everything empties the set.
    client.unsubscribe_market_all().unwrap();
    assert!(
        matches!(server2.recv_non_heartbeat().await, Upstream::MarketUnsubscribe(m) if m.all && m.items.is_empty())
    );
    assert!(client.market_subscriptions().is_empty());
}

#[tokio::test]
async fn a_reject_ends_a_pending_query_or_market_request_at_once() {
    let mut opts = options();
    opts.request_timeout = Duration::from_secs(30);
    let (client, mut events, mut server, _conns) = connected(opts).await;
    let started = std::time::Instant::now();
    let query = tokio::spawn({
        let c = client.clone();
        async move { c.query(QueryKind::Positions).await }
    });
    let Upstream::Query(q) = server.recv_non_heartbeat().await else {
        panic!("expected a query");
    };
    server
        .send(Downstream::Reject(Reject {
            code: 6003,
            ref_msg_type: MsgType::Query.as_u8(),
            client_ref: q.request_id,
            text: "position service unavailable".into(),
        }))
        .await;
    let r = query.await.unwrap().unwrap();
    assert_eq!((r.status, r.parts), (6003, 0));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "ended by the reject, not by the timeout"
    );
    assert!(matches!(next_event(&mut events).await, Event::Reject(x) if x.client_ref == q.request_id));

    // A detached query gets its result event right after the reject.
    let id = client.submit_query(QueryKind::Orders).unwrap();
    let _ = server.recv_non_heartbeat().await;
    server
        .send(Downstream::Reject(Reject {
            code: 2206,
            ref_msg_type: MsgType::Query.as_u8(),
            client_ref: id,
            text: "account mismatch".into(),
        }))
        .await;
    assert!(matches!(next_event(&mut events).await, Event::Reject(_)));
    assert!(
        matches!(next_event(&mut events).await, Event::QueryResult { request_id, result: Ok(r) } if request_id == id && r.status == 2206)
    );

    // A rejected market-data request (for example by a gateway without market data) is answered.
    let id = client.subscribe_market(&[item("600519")]).unwrap();
    let _ = server.recv_non_heartbeat().await;
    server
        .send(Downstream::Reject(Reject {
            code: 4004,
            ref_msg_type: MsgType::MarketSubscribe.as_u8(),
            client_ref: id,
            text: "market data is served by the gateway only".into(),
        }))
        .await;
    assert!(matches!(next_event(&mut events).await, Event::Reject(_)));
    match next_event(&mut events).await {
        Event::SubscribeResult(r) => assert_eq!((r.request_id, r.status, r.active.len()), (id, 4004, 0)),
        other => panic!("expected the request's result, got {other:?}"),
    }
    assert_eq!(
        client.market_subscriptions(),
        vec![item("600519")],
        "the desired set stays"
    );
}

// ---------------------------------------------------------------------------
// Targets
// ---------------------------------------------------------------------------

/// The `TargetSet` sample of the client protocol (request ID 12): buy 600519 for 3,000,000.00
/// CNY, base_rev 0, no note.
const TARGET_SET_SAMPLE: &str =
    "000000271441303031303030303030310000000c020636303035313901010000000011e1a3000000000000";

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

/// A target row of `symbol` at version `rev`: `side` for 3,000,000 CNY (no target with `None`),
/// with the day's totals bought 1,000 for 1,705,000 and sold 200 for 342,400.
pub(crate) fn target_row(symbol: &str, side: Option<Side>, rev: u32) -> TargetSnapshot {
    TargetSnapshot {
        market: Market::CnA,
        symbol: symbol.into(),
        ccy: Ccy::CNY,
        trading_day: 20261106,
        side,
        amount: if side.is_some() {
            Amount::from_units(3_000_000)
        } else {
            Amount::ZERO
        },
        rev,
        set_us: 1_793_930_112_000_000,
        set_session_id: 77,
        source: TargetSource::Client,
        prev_side: None,
        prev_amount: Amount::ZERO,
        legs_day: 20261106,
        day_buy_qty: 1_000,
        day_buy_amt: Amount::from_units(1_705_000),
        day_sell_qty: 200,
        day_sell_amt: Amount::from_units(342_400),
        note: String::new(),
    }
}

async fn recv_target(server: &mut FakeServer) -> TargetSet {
    match server.recv_non_heartbeat().await {
        Upstream::TargetSet(t) => t,
        other => panic!("expected a target change, got {other:?}"),
    }
}

/// The one-part answer to a target change: the rows, or a status without a row.
fn target_answer(request_id: u32, status: u16, rows: Vec<TargetSnapshot>) -> Downstream {
    let body = if rows.is_empty() {
        QueryBody::Empty
    } else {
        QueryBody::Targets(rows)
    };
    Downstream::QueryResponse(QueryResponse {
        request_id,
        is_last: true,
        status,
        body,
    })
}

#[tokio::test]
async fn set_target_sends_the_sample_frame_and_returns_the_answer() {
    let (client, mut events, mut server, _conns) = connected(options()).await;
    let answer = tokio::spawn({
        let c = client.clone();
        async move {
            c.set_target(TargetRequest::set(Market::CnA, "600519", Side::Buy, 300_000_000, 0))
                .await
        }
    });
    let t = recv_target(&mut server).await;
    // Byte for byte the protocol's sample, with this client's request ID.
    let mut sample = unhex(TARGET_SET_SAMPLE);
    sample[16..20].copy_from_slice(&t.request_id.to_be_bytes());
    assert_eq!(Upstream::TargetSet(t.clone()).to_frame().unwrap(), sample);
    server
        .send(target_answer(
            t.request_id,
            0,
            vec![target_row("600519", Some(Side::Buy), 1)],
        ))
        .await;
    let r = answer.await.unwrap().unwrap();
    assert_eq!(
        (r.request_id, r.kind, r.status, r.parts),
        (t.request_id, QueryKind::Targets, 0, 1)
    );
    assert_eq!(r.targets, vec![target_row("600519", Some(Side::Buy), 1)]);

    // A conflict keeps the current row and the status.
    let answer = tokio::spawn({
        let c = client.clone();
        async move {
            c.set_target(TargetRequest::clear(Market::CnA, "600519", 0).with_note("分三天建仓"))
                .await
        }
    });
    let t = recv_target(&mut server).await;
    assert_eq!(
        (t.action, t.side, t.amount_minor, t.base_rev, t.note.as_str()),
        (WireTargetAction::Clear, None, 0, 0, "分三天建仓")
    );
    server
        .send(target_answer(
            t.request_id,
            5013,
            vec![target_row("600519", Some(Side::Buy), 1)],
        ))
        .await;
    let r = answer.await.unwrap().unwrap();
    assert_eq!(
        (r.reject_code(), r.targets.len(), r.targets[0].rev),
        (Some(RejectCode::TargetConflict), 1, 1)
    );
    assert!(r.positions.is_empty() && r.cash.is_empty());

    // Without waiting: the answer arrives as a query result of kind Targets.
    let id = client
        .submit_target(TargetRequest::set(Market::CnA, "000001", Side::Sell, 50_000_000, 3))
        .unwrap();
    let t = recv_target(&mut server).await;
    assert_eq!(
        (t.request_id, t.side, t.amount_minor, t.base_rev),
        (id, Some(Side::Sell), 50_000_000, 3)
    );
    server.send(target_answer(id, 5014, Vec::new())).await;
    match next_event(&mut events).await {
        Event::QueryResult {
            request_id,
            result: Ok(r),
        } => assert_eq!(
            (request_id, r.kind, r.status, r.targets.len()),
            (id, QueryKind::Targets, 5014, 0)
        ),
        other => panic!("expected the target answer, got {other:?}"),
    }
}

#[tokio::test]
async fn a_reject_ends_a_target_change_and_malformed_changes_are_not_sent() {
    let mut opts = options();
    opts.request_timeout = Duration::from_secs(30);
    let (client, mut events, mut server, _conns) = connected(opts).await;
    let started = std::time::Instant::now();
    // Over the order rate limit: the Reject echoes the request ID and ends the change at once.
    let answer = tokio::spawn({
        let c = client.clone();
        async move {
            c.set_target(TargetRequest::set(Market::CnA, "600519", Side::Buy, 100, 0))
                .await
        }
    });
    let t = recv_target(&mut server).await;
    server
        .send(Downstream::Reject(Reject {
            code: 6001,
            ref_msg_type: MsgType::TargetSet.as_u8(),
            client_ref: t.request_id,
            text: "rate limited".into(),
        }))
        .await;
    let r = answer.await.unwrap().unwrap();
    assert_eq!(
        (r.request_id, r.kind, r.status, r.parts, r.targets.len()),
        (t.request_id, QueryKind::Targets, 6001, 0, 0)
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "ended by the reject, not by the timeout"
    );
    assert!(
        matches!(next_event(&mut events).await, Event::Reject(x) if x.client_ref == t.request_id && x.code == 6001)
    );

    // Without waiting: the result event follows the reject.
    let id = client
        .submit_target(TargetRequest::clear(Market::CnA, "600519", 1))
        .unwrap();
    let _ = recv_target(&mut server).await;
    server
        .send(Downstream::Reject(Reject {
            code: 2206,
            ref_msg_type: MsgType::TargetSet.as_u8(),
            client_ref: id,
            text: "account mismatch".into(),
        }))
        .await;
    assert!(matches!(next_event(&mut events).await, Event::Reject(_)));
    assert!(
        matches!(next_event(&mut events).await, Event::QueryResult { request_id, result: Ok(r) } if request_id == id && r.status == 2206)
    );

    // Malformed changes fail locally and send nothing.
    for bad in [
        TargetRequest::set(Market::CnA, "600519", Side::Buy, 100, 0).with_note("n".repeat(MAX_TARGET_NOTE_LEN + 1)),
        TargetRequest::set(Market::CnA, "600519", Side::Buy, 0, 0),
        TargetRequest::clear(Market::CnA, "", 0),
        TargetRequest::clear(Market::CnA, "TOO-LONG-SYMBOL-NAME", 0),
    ] {
        assert!(
            matches!(client.submit_target(bad.clone()), Err(ClientError::Wire(_))),
            "{bad:?}"
        );
        assert!(matches!(client.set_target(bad).await, Err(ClientError::Wire(_))));
    }
    let id = client
        .submit_target(TargetRequest::clear(Market::CnA, "600519", 2))
        .unwrap();
    assert_eq!(
        recv_target(&mut server).await.request_id,
        id,
        "nothing was sent before this change"
    );
}

#[tokio::test]
async fn a_reject_without_a_request_id_does_not_end_a_target_change() {
    let mut opts = options();
    opts.request_timeout = Duration::from_secs(1);
    let (client, mut events, mut server, _conns) = connected(opts).await;
    let answer = tokio::spawn({
        let c = client.clone();
        async move {
            c.set_target(TargetRequest::set(Market::CnA, "600519", Side::Buy, 100, 0))
                .await
        }
    });
    let _ = recv_target(&mut server).await;
    // A malformed message is rejected with client_ref 0, which names no request.
    server
        .send(Downstream::Reject(Reject {
            code: 4005,
            ref_msg_type: MsgType::TargetSet.as_u8(),
            client_ref: 0,
            text: "invalid field".into(),
        }))
        .await;
    assert!(matches!(next_event(&mut events).await, Event::Reject(x) if x.code == 4005));
    assert!(matches!(
        answer.await.unwrap(),
        Err(ClientError::Timeout("target response"))
    ));

    // A pending change ends with the connection.
    let answer = tokio::spawn({
        let c = client.clone();
        async move { c.set_target(TargetRequest::clear(Market::CnA, "600519", 1)).await }
    });
    let _ = recv_target(&mut server).await;
    drop(server);
    assert!(matches!(answer.await.unwrap(), Err(ClientError::Closed)));
}

// ---------------------------------------------------------------------------
// Bar pages
// ---------------------------------------------------------------------------

/// 2026-11-02 09:30 Shanghai.
const OPEN: i64 = 1_793_583_000_000_000;
const BAR: i64 = 300_000_000;

fn bar_item(end: i64) -> BarItem {
    let p = Price::new(170_000 + end / BAR % 100, 2).unwrap();
    BarItem {
        bar_end_us: end,
        open: p,
        high: p,
        low: p,
        close: p,
        volume: 100,
        is_final: true,
    }
}

/// A page of the morning's bars after the request's cursor, `per_page` at a time.
fn morning_page(b: &kunlun_common::wire::client::BarsRequest, per_page: usize) -> Downstream {
    let all: Vec<i64> = (1..=24).map(|i| OPEN + i * BAR).filter(|e| *e > b.cursor_us).collect();
    let bars: Vec<BarItem> = all.iter().take(per_page).map(|e| bar_item(*e)).collect();
    let next = bars.last().map_or(b.cursor_us, |x| x.bar_end_us);
    Downstream::BarsResponse(BarsResponse {
        request_id: b.request_id,
        result: 0,
        bars,
        next_cursor_us: next,
        has_more: all.len() > per_page,
    })
}

async fn recv_bars(server: &mut FakeServer) -> kunlun_common::wire::client::BarsRequest {
    match server.recv_non_heartbeat().await {
        Upstream::BarsRequest(b) => b,
        other => panic!("expected a bars request, got {other:?}"),
    }
}

#[tokio::test]
async fn a_bar_page_is_answered_and_a_reject_or_a_disconnect_ends_it() {
    let mut opts = options();
    opts.request_timeout = Duration::from_secs(30);
    let (client, mut events, mut server, _conns) = connected(opts).await;
    let req = BarsRequest::cna_5m("600519", OPEN, OPEN + 24 * BAR).with_limit(10);
    let page = tokio::spawn({
        let (c, r) = (client.clone(), req.clone());
        async move { c.bars(&r).await }
    });
    let b = recv_bars(&mut server).await;
    assert_eq!(
        (
            b.full_account,
            b.market,
            b.symbol.as_str(),
            b.period_s,
            b.from_us,
            b.to_us,
            b.cursor_us,
            b.limit,
            b.include_forming
        ),
        (fa(), Market::CnA, "600519", 300, OPEN, OPEN + 24 * BAR, 0, 10, false)
    );
    assert_ne!(b.request_id, 0);
    server.send(morning_page(&b, 10)).await;
    let page = page.await.unwrap().unwrap();
    assert!(page.is_ok());
    assert_eq!(
        (page.request_id, page.bars.len(), page.next_cursor_us, page.has_more),
        (b.request_id, 10, OPEN + 10 * BAR, true)
    );

    // Without waiting: the page arrives as an event.
    let id = client.submit_bars(&req.clone().with_cursor(OPEN + 20 * BAR)).unwrap();
    let b = recv_bars(&mut server).await;
    assert_eq!((b.request_id, b.cursor_us), (id, OPEN + 20 * BAR));
    server.send(morning_page(&b, 10)).await;
    match next_event(&mut events).await {
        Event::BarsResult {
            request_id,
            result: Ok(p),
        } => assert_eq!((request_id, p.bars.len(), p.has_more), (id, 4, false)),
        other => panic!("{other:?}"),
    }

    // A Reject (a gateway without bar pages) ends the request at once: unavailable, with the code.
    let started = std::time::Instant::now();
    let page = tokio::spawn({
        let (c, r) = (client.clone(), req.clone().with_cursor(OPEN + 5 * BAR));
        async move { c.bars(&r).await }
    });
    let b = recv_bars(&mut server).await;
    server
        .send(Downstream::Reject(Reject {
            code: 4004,
            ref_msg_type: MsgType::BarsRequest.as_u8(),
            client_ref: b.request_id,
            text: "not served".into(),
        }))
        .await;
    let page = page.await.unwrap().unwrap();
    assert_eq!(
        (page.bars_result(), page.reject_code, page.next_cursor_us, page.has_more),
        (Some(BarsResult::Unavailable), 4004, OPEN + 5 * BAR, false)
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "ended by the reject, not by the timeout"
    );
    assert!(matches!(next_event(&mut events).await, Event::Reject(r) if r.code == 4004));

    // Invalid symbols never leave the client.
    assert!(matches!(
        client.bars(&BarsRequest::cna_5m("", OPEN, OPEN)).await,
        Err(ClientError::Wire(_))
    ));

    // A disconnect ends pending requests of both kinds.
    let waiting = tokio::spawn({
        let (c, r) = (client.clone(), req.clone());
        async move { c.bars(&r).await }
    });
    let _ = recv_bars(&mut server).await;
    let id = client.submit_bars(&req).unwrap();
    let _ = recv_bars(&mut server).await;
    drop(server);
    assert!(matches!(waiting.await.unwrap(), Err(ClientError::Closed)));
    let mut ended = false;
    for _ in 0..3 {
        if let Event::BarsResult {
            request_id,
            result: Err(ClientError::Closed),
        } = next_event(&mut events).await
        {
            assert_eq!(request_id, id);
            ended = true;
            break;
        }
    }
    assert!(ended, "the detached request ended with the connection");
    assert!(matches!(client.bars(&req).await, Err(ClientError::Closed)));
}

#[tokio::test]
async fn bars_all_reads_page_by_page_until_the_end_a_limit_or_a_cancel() {
    let (client, _events, mut server, _conns) = connected(options()).await;
    let req = BarsRequest::cna_5m("600519", OPEN, OPEN + 24 * BAR).with_limit(5);
    // The server answers every request of the morning, 5 bars a page; the second request is
    // rate limited once and asked for again.
    let answering = tokio::spawn(async move {
        let mut asked = Vec::new();
        let mut limited = false;
        loop {
            let b = match server.recv_or_end().await {
                Some(Upstream::BarsRequest(b)) => b,
                Some(_) => continue,
                None => break,
            };
            asked.push(b.cursor_us);
            if asked.len() == 2 && !limited {
                limited = true;
                server
                    .send(Downstream::BarsResponse(BarsResponse {
                        request_id: b.request_id,
                        result: BarsResult::RateLimited.as_u8(),
                        bars: vec![],
                        next_cursor_us: b.cursor_us,
                        has_more: false,
                    }))
                    .await;
                continue;
            }
            if b.symbol == "000002" {
                server
                    .send(Downstream::BarsResponse(BarsResponse {
                        request_id: b.request_id,
                        result: BarsResult::UnknownSymbol.as_u8(),
                        bars: vec![],
                        next_cursor_us: b.cursor_us,
                        has_more: false,
                    }))
                    .await;
                continue;
            }
            server.send(morning_page(&b, 5)).await;
        }
        asked
    });

    let mut seen = Vec::new();
    let all = client
        .bars_all(&req, DEFAULT_MAX_BAR_PAGES, None, |p| seen.push(p.bars.len()))
        .await
        .unwrap();
    assert_eq!(all.end, BarsEnd::Complete);
    assert_eq!(
        all.bars.iter().map(|b| b.bar_end_us).collect::<Vec<_>>(),
        (1..=24).map(|i| OPEN + i * BAR).collect::<Vec<_>>()
    );
    assert_eq!(
        (all.pages, seen),
        (5, vec![5, 5, 5, 5, 4]),
        "the rate-limited answer was asked again, not counted"
    );
    assert_eq!(
        (all.next_cursor_us, all.bars_result()),
        (OPEN + 24 * BAR, Some(BarsResult::Ok))
    );

    // A page limit stops with the cursor to continue from; continuing finishes the range.
    let part = client.bars_all(&req, 2, None, |_| {}).await.unwrap();
    assert_eq!(
        (part.end, part.pages, part.bars.len(), part.next_cursor_us),
        (BarsEnd::PageLimit, 2, 10, OPEN + 10 * BAR)
    );
    let rest = client
        .bars_all(&req.clone().with_cursor(part.next_cursor_us), 10, None, |_| {})
        .await
        .unwrap();
    assert_eq!((rest.end, rest.bars.len()), (BarsEnd::Complete, 14));
    // A cancel flag set before a page stops the reading.
    let cancel = AtomicBool::new(false);
    let mut pages = 0;
    let stopped = client
        .bars_all(&req, 10, Some(&cancel), |_| {
            pages += 1;
            cancel.store(true, Ordering::Release);
        })
        .await
        .unwrap();
    assert_eq!(
        (stopped.end, stopped.pages, pages, stopped.bars.len()),
        (BarsEnd::Cancelled, 1, 1, 5)
    );
    // A page that is not ok ends the reading with its result.
    let failed = client
        .bars_all(&BarsRequest::cna_5m("000002", OPEN, OPEN + BAR), 10, None, |_| {})
        .await
        .unwrap();
    assert_eq!(
        (failed.end, failed.bars_result(), failed.pages, failed.bars.len()),
        (BarsEnd::Failed, Some(BarsResult::UnknownSymbol), 1, 0)
    );

    client.close().await;
    let asked = answering.await.unwrap();
    assert_eq!(
        &asked[..6],
        [
            0,
            OPEN + 5 * BAR,
            OPEN + 5 * BAR,
            OPEN + 10 * BAR,
            OPEN + 15 * BAR,
            OPEN + 20 * BAR
        ],
        "each page from the last one's cursor"
    );
}

/// Twelve shares `600000` … `600011` of the master, named `测试00` … (`600002` is `万  科Ａ`).
fn master_items() -> Vec<kunlun_common::instrument::wire::InstrumentItem> {
    (0..12)
        .map(|i| kunlun_common::instrument::wire::InstrumentItem {
            symbol: format!("{:06}", 600_000 + i),
            exchange: 1,
            board: 1,
            status: 1,
            flags: kunlun_common::instrument::Flags::NONE,
            limit_source: 2,
            limit_pct: 10,
            name: if i == 2 {
                "万  科Ａ".into()
            } else {
                format!("测试{i:02}")
            },
            prev_close_m: Some(1_000 + i64::from(i)),
            limit_up_m: Some(1_100 + i64::from(i)),
            limit_down_m: Some(900 + i64::from(i)),
            min_qty: 100,
            qty_step: 100,
            list_date: 19_991_110,
            industry: (i == 0).then(|| "银行·股份制银行".to_string()),
        })
        .collect()
}

/// A page of the master of `day` at revision `rev` after the request's cursor, `per_page` rows
/// at a time (the head says today is 2026-11-13, still pending).
fn master_page(r: &kunlun_common::wire::client::InstrumentsRequest, day: u32, rev: u32, per_page: usize) -> Downstream {
    use kunlun_common::wire::client::InstrumentsResponse;
    let all: Vec<_> = master_items().into_iter().filter(|i| i.symbol > r.cursor).collect();
    let items: Vec<_> = all.iter().take(per_page).cloned().collect();
    let next_cursor = items.last().map_or_else(|| r.cursor.clone(), |i| i.symbol.clone());
    Downstream::InstrumentsResponse(InstrumentsResponse {
        request_id: r.request_id,
        result: 0,
        market: 2,
        trading_day: day,
        rev,
        phase: 2,
        total: 12,
        latest_day: 20261113,
        latest_status: 1,
        published_us: 7,
        px_scale: 2,
        items,
        next_cursor,
        has_more: all.len() > per_page,
    })
}

/// An answer without rows with `result` and the head of revision `rev`.
fn master_result(r: &kunlun_common::wire::client::InstrumentsRequest, result: u8, rev: u32) -> Downstream {
    use kunlun_common::wire::client::InstrumentsResponse;
    let mut resp = InstrumentsResponse::empty(
        r.request_id,
        2,
        kunlun_common::data_query::instrument::InstrumentsResult::from_u8(result).unwrap(),
        "",
    );
    resp.trading_day = 20261112;
    resp.rev = rev;
    resp.latest_day = 20261113;
    resp.latest_status = 1;
    Downstream::InstrumentsResponse(resp)
}

async fn recv_instruments(server: &mut FakeServer) -> kunlun_common::wire::client::InstrumentsRequest {
    match server.recv_non_heartbeat().await {
        Upstream::InstrumentsRequest(r) => r,
        other => panic!("expected an instruments request, got {other:?}"),
    }
}

#[tokio::test]
async fn an_instrument_page_is_answered_and_a_reject_or_a_disconnect_ends_it() {
    use crate::instruments::InstrumentsRequest;
    use kunlun_common::data_query::instrument::InstrumentsResult;
    use kunlun_common::instrument::{DayStatus, InstrumentPhase};

    let mut opts = options();
    opts.request_timeout = Duration::from_secs(30);
    let (client, mut events, mut server, _conns) = connected(opts).await;
    let req = InstrumentsRequest::cna().with_limit(5);
    let page = tokio::spawn({
        let (c, r) = (client.clone(), req.clone());
        async move { c.instruments_page(&r).await }
    });
    let r = recv_instruments(&mut server).await;
    assert_eq!(
        (
            r.full_account,
            r.market,
            r.trading_day,
            r.rev,
            r.cursor.as_str(),
            r.limit
        ),
        (fa(), Market::CnA, 0, 0, "", 5)
    );
    assert_ne!(r.request_id, 0);
    server.send(master_page(&r, 20261112, 2, 5)).await;
    let page = page.await.unwrap().unwrap();
    assert!(page.is_ok());
    assert_eq!(
        (
            page.request_id,
            page.items.len(),
            page.next_cursor.as_str(),
            page.has_more
        ),
        (r.request_id, 5, "600004", true)
    );
    assert_eq!(
        (
            page.trading_day,
            page.rev,
            page.phase(),
            page.total,
            page.latest_day,
            page.latest_status()
        ),
        (
            20261112,
            2,
            Some(InstrumentPhase::Confirmed),
            12,
            20261113,
            Some(DayStatus::Pending)
        )
    );
    assert_eq!(page.items[2].name, "万  科Ａ");

    // The head: the first page with one row.
    let head = tokio::spawn({
        let c = client.clone();
        async move { c.instruments_head(Market::CnA).await }
    });
    let r = recv_instruments(&mut server).await;
    assert_eq!((r.trading_day, r.rev, r.cursor.as_str(), r.limit), (0, 0, "", 1));
    server.send(master_page(&r, 20261112, 2, 1)).await;
    let head = head.await.unwrap().unwrap();
    assert_eq!((head.trading_day, head.rev, head.items.len()), (20261112, 2, 1));

    // A Reject (a gateway without the instrument master) ends the request at once: unavailable,
    // with the code, and the server does not provide it.
    let started = std::time::Instant::now();
    let page = tokio::spawn({
        let (c, r) = (
            client.clone(),
            req.clone().with_cursor("600004").with_rev(2).with_day(20261112),
        );
        async move { c.instruments_page(&r).await }
    });
    let r = recv_instruments(&mut server).await;
    assert_eq!((r.trading_day, r.rev, r.cursor.as_str()), (20261112, 2, "600004"));
    server
        .send(Downstream::Reject(Reject {
            code: 4004,
            ref_msg_type: MsgType::InstrumentsRequest.as_u8(),
            client_ref: r.request_id,
            text: "not served".into(),
        }))
        .await;
    let page = page.await.unwrap().unwrap();
    assert_eq!(
        (
            page.instruments_result(),
            page.reject_code,
            page.next_cursor.as_str(),
            page.has_more
        ),
        (Some(InstrumentsResult::Unavailable), 4004, "600004", false)
    );
    assert!(page.not_served());
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "ended by the reject, not by the timeout"
    );
    assert!(matches!(next_event(&mut events).await, Event::Reject(r) if r.code == 4004));

    // A malformed cursor never leaves the client.
    assert!(matches!(
        client
            .instruments_page(&InstrumentsRequest::cna().with_cursor("6005|9"))
            .await,
        Err(ClientError::Wire(_))
    ));

    // A disconnect ends a pending request.
    let waiting = tokio::spawn({
        let (c, r) = (client.clone(), req.clone());
        async move { c.instruments_page(&r).await }
    });
    let _ = recv_instruments(&mut server).await;
    drop(server);
    assert!(matches!(waiting.await.unwrap(), Err(ClientError::Closed)));
    assert!(matches!(client.instruments_page(&req).await, Err(ClientError::Closed)));
}

#[tokio::test]
async fn instruments_all_reads_one_revision_and_starts_again_once_when_it_changes() {
    use crate::instruments::{InstrumentsEnd, TodayStatus, DEFAULT_MAX_INSTRUMENT_PAGES};
    use kunlun_common::data_query::instrument::InstrumentsResult;
    use kunlun_common::instrument::DayStatus;

    let (client, _events, mut server, _conns) = connected(options()).await;
    // The server: pages of five; the second request is rate limited once; while the first reading
    // runs, revision 3 replaces revision 2 (one `changed`); day 20261111 is not found; day
    // 20261110 changes on every page after the first.
    let answering = tokio::spawn(async move {
        let mut asked = Vec::new();
        let mut limited = false;
        let mut rev = 2;
        loop {
            let r = match server.recv_or_end().await {
                Some(Upstream::InstrumentsRequest(r)) => r,
                Some(_) => continue,
                None => break,
            };
            asked.push((r.trading_day, r.rev, r.cursor.clone()));
            if asked.len() == 2 && !limited {
                limited = true;
                server
                    .send(master_result(&r, InstrumentsResult::RateLimited.as_u8(), 0))
                    .await;
                continue;
            }
            if r.trading_day == 20261111 {
                server
                    .send(master_result(&r, InstrumentsResult::NotFound.as_u8(), 0))
                    .await;
                continue;
            }
            if r.trading_day == 20261110 {
                let answer = if r.rev == 0 {
                    master_page(&r, 20261110, 7, 5)
                } else {
                    master_result(&r, InstrumentsResult::Changed.as_u8(), r.rev + 1)
                };
                server.send(answer).await;
                continue;
            }
            if r.cursor == "600009" && rev == 2 {
                rev = 3;
            }
            if r.rev != 0 && r.rev != rev {
                server
                    .send(master_result(&r, InstrumentsResult::Changed.as_u8(), rev))
                    .await;
                continue;
            }
            server.send(master_page(&r, 20261112, rev, 5)).await;
        }
        asked
    });

    let mut seen = Vec::new();
    let set = client
        .instruments_all(Market::CnA, 0, DEFAULT_MAX_INSTRUMENT_PAGES, None, |p| {
            seen.push((p.result, p.items.len()))
        })
        .await
        .unwrap();
    assert_eq!(
        (set.end, set.trading_day, set.rev, set.total, set.len(), set.restarts),
        (InstrumentsEnd::Complete, 20261112, 3, 12, 12, 1)
    );
    assert_eq!(
        seen,
        [(0, 5), (0, 5), (3, 0), (0, 5), (0, 5), (0, 2)],
        "the rate-limited answer was asked again, not counted; changed started over"
    );
    assert_eq!(set.pages, 6);
    assert_eq!(
        set.items.iter().map(|i| i.symbol.as_str()).collect::<Vec<_>>(),
        master_items().iter().map(|i| i.symbol.as_str()).collect::<Vec<_>>()
    );
    assert_eq!(set.label("600002"), "万  科Ａ (600002)");
    assert_eq!(set.label("600519"), "600519");
    assert_eq!(
        (set.latest_day, set.latest_status, set.today_status(20261113)),
        (20261113, Some(DayStatus::Pending), TodayStatus::Pending)
    );
    assert!(!set.prices_current(20261113) && set.prices_current(20261112));
    assert!(set.is_complete());

    // A page limit stops the reading.
    let part = client.instruments_all(Market::CnA, 0, 2, None, |_| {}).await.unwrap();
    assert_eq!((part.end, part.pages, part.len()), (InstrumentsEnd::PageLimit, 2, 10));
    // A cancel flag set before a page stops it too.
    let cancel = AtomicBool::new(false);
    let stopped = client
        .instruments_all(Market::CnA, 0, 10, Some(&cancel), |_| {
            cancel.store(true, Ordering::Release)
        })
        .await
        .unwrap();
    assert_eq!(
        (stopped.end, stopped.pages, stopped.len()),
        (InstrumentsEnd::Cancelled, 1, 5)
    );
    // A day without a ready master: failed with not_found, still saying how the newest day stands.
    let missing = client
        .instruments_all(Market::CnA, 20261111, 10, None, |_| {})
        .await
        .unwrap();
    assert_eq!(
        (missing.end, missing.instruments_result(), missing.pages, missing.len()),
        (InstrumentsEnd::Failed, Some(InstrumentsResult::NotFound), 1, 0)
    );
    assert_eq!(
        (missing.latest_day, missing.latest_status),
        (20261113, Some(DayStatus::Pending))
    );
    // A revision that changes again after starting over: failed with changed (the rows read
    // before are not a whole master).
    let unstable = client
        .instruments_all(Market::CnA, 20261110, 10, None, |_| {})
        .await
        .unwrap();
    assert_eq!(
        (
            unstable.end,
            unstable.instruments_result(),
            unstable.restarts,
            unstable.pages
        ),
        (InstrumentsEnd::Failed, Some(InstrumentsResult::Changed), 1, 4)
    );
    assert!(!unstable.is_complete());

    client.close().await;
    let asked = answering.await.unwrap();
    let first: Vec<(u32, u32, String)> = asked.iter().take(7).cloned().collect();
    assert_eq!(
        first,
        [
            (0, 0, String::new()),
            (20261112, 2, "600004".to_string()),
            (20261112, 2, "600004".to_string()),
            (20261112, 2, "600009".to_string()),
            (0, 0, String::new()),
            (20261112, 3, "600004".to_string()),
            (20261112, 3, "600009".to_string()),
        ],
        "each page held to the first page's day and revision; changed starts from the first page"
    );
}
