//! A gateway in this process that speaks as much of the client protocol as the window needs: the
//! login, the queries of the day's orders, positions, cash and targets, new orders and cancels,
//! market-data subscriptions with a current value, pages of bars, and what a test pushes.
//!
//! Orders sent from one connection reach the account's other connections as the account service
//! sends them: the status without the request's `client_ref`, the execution report as it is. Every
//! other query, and the instrument master, the risk plan, the tasks and the fill history, are
//! answered as a server that does not provide them would.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use chrono::{Datelike, Weekday};
use futures::{SinkExt, StreamExt};
use kunlun_client::{
    utc_to_market_local, Amount, CashSnapshot, Ccy, MarkKind, Market, OrdStatus, PositionSnapshot, Price, Side,
    TargetSnapshot, TargetSource, TradeClass,
};
use kunlun_common::engine::{ExecReport as FixReport, ExecType};
use kunlun_common::error::RejectCode;
use kunlun_common::fix_protocol::dialect::{encode_exec_report, Header};
use kunlun_common::market::Exchange;
use kunlun_common::order_types::{OrdType, TimeInForce};
use kunlun_common::tls_cert::{generate_ca, issue_server_cert};
use kunlun_common::wire::client::{
    BarItem, BarsResponse, Credential, Downstream, ExecReport, FillsResponse, InstrumentsRequest, LoginResponse,
    MarketData, MarketItem, MarketRejectReason, MarketState, MsgType, OrderSnapshot, OrderStatus, QueryBody, QueryKind,
    QueryResponse, Reject, RejectedItem, ServerCodec, SubscribeResponse, Upstream,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{broadcast, watch};
use tokio_util::codec::Framed;

/// The account the tests log in as.
pub const ACCOUNT: &str = "A0010000001";
/// The password the gateway accepts.
pub const PASSWORD: &str = "chan-test-pw";

const MINUTE: i64 = 60_000_000;
const DAY: i64 = 86_400_000_000;

/// What the gateway holds and answers with.
#[derive(Default)]
pub struct State {
    /// The day's orders, as `Query Orders` lists them
    pub orders: Vec<OrderSnapshot>,
    /// The positions answer
    pub positions: Vec<PositionSnapshot>,
    /// The cash answer
    pub cash: Vec<CashSnapshot>,
    /// The targets answer
    pub targets: Vec<TargetSnapshot>,
    /// Symbols one connection may subscribe; 0: any number
    pub sub_limit: usize,
    /// `Query Orders` is not answered
    pub hold_orders: bool,
    /// New orders are left in the off-hours queue: the status says so and there is no execution report
    pub queue_new: bool,
    next_order_id: u64,
    reply_seq: u64,
    max_active: usize,
}

/// A message for the open connections; `from` is the connection that caused it.
#[derive(Clone)]
struct Push {
    from: Option<u64>,
    msg: Downstream,
}

type Seen = Arc<Mutex<Vec<String>>>;
type Shared = Arc<Mutex<State>>;

/// The gateway.
pub struct FakeGateway {
    /// `host:port` to log in to
    pub addr: String,
    /// The CA certificate that verifies it
    pub ca_pem: String,
    seen: Seen,
    state: Shared,
    pushes: broadcast::Sender<Push>,
    _drops: watch::Sender<u32>,
    _rt: tokio::runtime::Runtime,
}

/// The time now in UTC microseconds.
fn now_us() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_micros()).unwrap_or(0))
}

/// A price of two decimals from a text such as `1523.10`.
pub fn px(text: &str) -> Price {
    text.parse::<Price>().unwrap().rescale(2).unwrap()
}

/// The ClOrdID of the order `id`.
fn cl_ord_id(id: u64) -> String {
    format!("Nchan{id:07}")
}

/// The Shanghai day now, `YYYYMMDD`.
fn today() -> u32 {
    utc_to_market_local(Market::CnA, now_us()).map_or(0, |t| t.year() as u32 * 10_000 + t.month() * 100 + t.day())
}

/// A pushed value of `symbol` for the bar that closes next: the close is 1,010.00 over a previous
/// close of 1,000.00.
fn md_value(symbol: &str) -> Downstream {
    let now = now_us();
    Downstream::MarketData(MarketData {
        market: Market::CnA,
        symbol: symbol.into(),
        trading_day: today(),
        period_s: 300,
        bar_end_us: (now / (5 * MINUTE) + 1) * 5 * MINUTE,
        open: px("1000"),
        high: px("1012"),
        low: px("995"),
        close: px("1010"),
        volume: 10_000,
        is_final: false,
        prev_close: Some(px("1000")),
        fresh_until_us: now + 3_600_000_000,
        state: MarketState::Open.as_u8(),
    })
}

/// The bars of `symbol` between `from_us` and `to_us`: 09:35, 11:30 and 15:00 of every weekday,
/// complete.
fn bars(from_us: i64, to_us: i64, after_us: i64) -> Vec<BarItem> {
    let mut out = Vec::new();
    let mut open = from_us;
    while open < to_us {
        let weekday = utc_to_market_local(Market::CnA, open).map(|t| t.weekday());
        if !matches!(weekday, Some(Weekday::Sat | Weekday::Sun) | None) {
            for end in [5, 120, 330] {
                let at = open + end * MINUTE;
                if at <= to_us && at > after_us {
                    out.push(BarItem {
                        bar_end_us: at,
                        open: px("1000"),
                        high: px("1012"),
                        low: px("995"),
                        close: px("1005"),
                        volume: 1_000,
                        is_final: true,
                    });
                }
            }
        }
        open += DAY;
    }
    out
}

impl FakeGateway {
    /// Starts a gateway on a free port of this computer.
    pub fn start() -> Self {
        let ca = generate_ca("kunlun-chan test CA", 2).unwrap();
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
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(cfg));
        let rt = tokio::runtime::Runtime::new().unwrap();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let seen = Seen::default();
        let state: Shared = Arc::new(Mutex::new(State {
            next_order_id: 9001,
            ..State::default()
        }));
        let (drops, _) = watch::channel(0u32);
        let (pushes, _) = broadcast::channel(256);
        let ids = Arc::new(AtomicU64::new(1));
        let (log, shared, push_tx, drop_tx) = (seen.clone(), state.clone(), pushes.clone(), drops.clone());
        rt.spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                let me = ids.fetch_add(1, Ordering::SeqCst);
                let (log, shared, rx, drop_rx, tx) = (
                    log.clone(),
                    shared.clone(),
                    push_tx.subscribe(),
                    drop_tx.subscribe(),
                    push_tx.clone(),
                );
                tokio::spawn(async move {
                    if let Ok(tls) = acceptor.accept(tcp).await {
                        serve(Framed::new(tls, ServerCodec), me, &log, &shared, rx, tx, drop_rx).await;
                        log.lock().unwrap().push("end".into());
                    }
                });
            }
        });
        FakeGateway {
            addr,
            ca_pem: ca.cert_pem,
            seen,
            state,
            pushes,
            _drops: drops,
            _rt: rt,
        }
    }

    /// What the gateway saw, in order: `login`, `query orders`, `sub X,Y`, `unsub X`,
    /// `bars X`, `new X Side price qty`, `cancel N`, `end`.
    pub fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }

    /// How many entries of what the gateway saw start with `prefix`.
    pub fn count(&self, prefix: &str) -> usize {
        self.seen().iter().filter(|s| s.starts_with(prefix)).count()
    }

    /// Changes what the gateway holds.
    pub fn set(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state.lock().unwrap());
    }

    /// The most symbols any connection had subscribed at once.
    pub fn max_active(&self) -> usize {
        self.state.lock().unwrap().max_active
    }

    /// Sends `msg` to every connection.
    pub fn push(&self, msg: Downstream) {
        let _ = self.pushes.send(Push { from: None, msg });
    }

    /// Fills `qty` shares of the order `order_id` at `price` and reports it to every connection.
    pub fn fill(&self, order_id: u64, qty: u64, price: &str) {
        let report = {
            let mut s = self.state.lock().unwrap();
            let Some(i) = s.orders.iter().position(|o| o.order_id == order_id) else {
                return;
            };
            let at = px(price);
            let o = &mut s.orders[i];
            let (old_total, new_cum) = (
                i128::from(o.cum_qty) * i128::from(o.avg_px.map_or(0, |a| a.mantissa)),
                o.cum_qty + qty,
            );
            let total = old_total + i128::from(qty) * i128::from(at.mantissa);
            let avg = (total + i128::from(new_cum) / 2) / i128::from(new_cum);
            o.cum_qty = new_cum;
            o.leaves_qty = o.qty.saturating_sub(new_cum);
            o.avg_px = Price::new(i64::try_from(avg).unwrap(), 2);
            o.ord_status = if o.leaves_qty == 0 {
                OrdStatus::Filled
            } else {
                OrdStatus::PartiallyFilled
            };
            o.updated_us = u64::try_from(now_us()).unwrap_or(0);
            let o = o.clone();
            s.reply_seq += 1;
            let seq = s.reply_seq;
            fix_report(&o, ExecType::Trade, seq, qty, Some(at))
        };
        let _ = self.pushes.send(Push {
            from: None,
            msg: report,
        });
    }

    /// Tells every connection the order `order_id` is in `status` with `text`, as the account
    /// service tells the sessions of an account about an order of its queue.
    pub fn status(&self, order_id: u64, status: OrdStatus, text: &str) {
        let (cl, ts) = {
            let mut s = self.state.lock().unwrap();
            let ts = u64::try_from(now_us()).unwrap_or(0);
            let cl = s.orders.iter_mut().find(|o| o.order_id == order_id).map(|o| {
                o.ord_status = status;
                o.updated_us = ts;
                o.client_order_id.clone()
            });
            (cl.unwrap_or_default(), ts)
        };
        self.push(Downstream::OrderStatus(OrderStatus {
            full_account: ACCOUNT.parse().unwrap(),
            order_id,
            client_order_id: cl,
            client_ref: 0,
            ord_status: status,
            reject_code: 0,
            ts_us: ts,
            text: text.into(),
        }));
    }
}

/// An A-share snapshot of an order for the tests to put in `Query Orders`.
pub fn order_snapshot(
    order_id: u64,
    symbol: &str,
    side: Side,
    price: &str,
    qty: u64,
    status: OrdStatus,
) -> OrderSnapshot {
    OrderSnapshot {
        order_id,
        client_order_id: cl_ord_id(order_id),
        market: Market::CnA,
        symbol: symbol.into(),
        side,
        ord_type: OrdType::Limit,
        tif: TimeInForce::Day,
        price: px(price),
        qty,
        cum_qty: 0,
        leaves_qty: qty,
        ord_status: status,
        updated_us: u64::try_from(now_us()).unwrap_or(0),
        avg_px: None,
    }
}

/// A position of `qty` shares of `symbol`, all held since before today, marked at 1,000.00.
pub fn position(symbol: &str, qty: i64) -> PositionSnapshot {
    let mut p = PositionSnapshot {
        market: Market::CnA,
        symbol: symbol.into(),
        trade_class: TradeClass::Cash,
        ccy: Ccy::CNY,
        trading_day: today(),
        q_open: qty,
        qty,
        lots: 1,
        cost: Amount::ZERO,
        avg_cost: Some(px("990")),
        avg_px: Some(px("990")),
        mark: Some(px("1000")),
        mark_kind: MarkKind::None,
        mark_ts_us: 0,
        mark_stale: false,
        prev_close: Some(px("1000")),
        fifo_rev: 0,
        figures: Default::default(),
    };
    p.figures.market_value = format!("{}", qty * 1000).parse().unwrap();
    p
}

/// The targets row of `symbol`: an active buy target, with `sold` shares sold today.
pub fn target(symbol: &str, sold: i64) -> TargetSnapshot {
    TargetSnapshot {
        market: Market::CnA,
        symbol: symbol.into(),
        ccy: Ccy::CNY,
        trading_day: today(),
        side: Some(Side::Buy),
        amount: "100000".parse().unwrap(),
        rev: 1,
        set_us: 0,
        set_session_id: 0,
        source: TargetSource::Client,
        prev_side: None,
        prev_amount: Amount::ZERO,
        legs_day: 0,
        day_buy_qty: 0,
        day_buy_amt: Amount::ZERO,
        day_sell_qty: sold,
        day_sell_amt: Amount::ZERO,
        note: String::new(),
    }
}

/// The cash answer of an account with `cash` yuan.
pub fn cash_of(cash: &str) -> CashSnapshot {
    let c: Amount = cash.parse().unwrap();
    CashSnapshot {
        ccy: Ccy::CNY,
        transfers: c,
        flows: Amount::ZERO,
        cash: c,
        orders: Amount::ZERO,
        margin: Amount::ZERO,
        recallable: c,
    }
}

/// The FIX report of `o` as a message of the connections.
fn fix_report(o: &OrderSnapshot, exec_type: ExecType, seq: u64, last_qty: u64, last_px: Option<Price>) -> Downstream {
    let er = FixReport {
        exec_id: format!("F{seq:010}"),
        order_id: o.order_id,
        full_account: ACCOUNT.parse().unwrap(),
        client_order_id: o.client_order_id.clone(),
        orig_client_order_id: None,
        market: Market::CnA,
        exchange: Some(Exchange::Sse),
        symbol: o.symbol.clone(),
        side: o.side,
        ord_type: o.ord_type,
        tif: o.tif,
        exec_type,
        ord_status: o.ord_status,
        order_qty: o.qty,
        price: Some(o.price),
        last_qty,
        last_px,
        cum_qty: o.cum_qty,
        leaves_qty: o.leaves_qty,
        avg_px: o.avg_px,
        text: None,
        ord_rej_reason: None,
        transact_time_us: now_us(),
    };
    Downstream::ExecReport(ExecReport {
        reply_seq: seq,
        full_account: ACCOUNT.parse().unwrap(),
        fix: Bytes::from(encode_exec_report(
            &er,
            &Header::for_market(Market::CnA, "KUNLUN-ORD", seq, false, now_us()),
        )),
    })
}

/// The status message of `o` for the connection that asked, echoing its `client_ref`.
fn status_of(o: &OrderSnapshot, client_ref: u32) -> Downstream {
    Downstream::OrderStatus(OrderStatus {
        full_account: ACCOUNT.parse().unwrap(),
        order_id: o.order_id,
        client_order_id: o.client_order_id.clone(),
        client_ref,
        ord_status: o.ord_status,
        reject_code: 0,
        ts_us: o.updated_us,
        text: String::new(),
    })
}

fn answer(request_id: u32, status: u16, body: QueryBody, is_last: bool) -> Downstream {
    Downstream::QueryResponse(QueryResponse {
        request_id,
        is_last,
        status,
        body,
    })
}

async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
    mut io: Framed<S, ServerCodec>,
    me: u64,
    seen: &Seen,
    state: &Shared,
    mut pushes: broadcast::Receiver<Push>,
    outgoing: broadcast::Sender<Push>,
    mut drops: watch::Receiver<u32>,
) {
    let note = |s: String| seen.lock().unwrap().push(s);
    let Some(Ok(Upstream::Login(login))) = io.next().await else {
        return;
    };
    let accepted = matches!(&login.credential, Credential::Password(pw) if pw == PASSWORD);
    let fa = login.full_account;
    let response = LoginResponse {
        accepted,
        reject_code: if accepted { 0 } else { RejectCode::LoginFailed.as_u16() },
        full_account: fa,
        session_id: if accepted { 70 + me } else { 0 },
        server_time_ms: 1,
        text: if accepted { "login ok" } else { "login failed" }.into(),
    };
    let _ = io.send(&Downstream::LoginResponse(response)).await;
    if !accepted {
        return;
    }
    note("login".into());
    let mut active: BTreeSet<MarketItem> = BTreeSet::new();
    loop {
        let up = tokio::select! {
            up = io.next() => up,
            _ = drops.changed() => return,
            Ok(push) = pushes.recv() => {
                let msg = match push.msg {
                    Downstream::OrderStatus(mut s) if push.from != Some(me) => {
                        s.client_ref = 0;
                        Downstream::OrderStatus(s)
                    }
                    other => other,
                };
                if io.send(&msg).await.is_err() {
                    return;
                }
                continue;
            }
        };
        let Some(Ok(up)) = up else {
            return;
        };
        let mut out: Vec<Downstream> = Vec::new();
        match up {
            Upstream::Query(q) => match q.kind {
                QueryKind::Orders => {
                    note("query orders".into());
                    let (hold, orders) = {
                        let s = state.lock().unwrap();
                        (s.hold_orders, s.orders.clone())
                    };
                    if !hold {
                        out.push(answer(q.request_id, 0, QueryBody::Orders(orders), false));
                        out.push(answer(q.request_id, 0, QueryBody::Empty, true));
                    }
                }
                QueryKind::Order(id) => {
                    note(format!("query order {id}"));
                    let found: Vec<OrderSnapshot> = state
                        .lock()
                        .unwrap()
                        .orders
                        .iter()
                        .filter(|o| o.order_id == id)
                        .cloned()
                        .collect();
                    out.push(answer(q.request_id, 0, QueryBody::Orders(found), true));
                }
                QueryKind::Positions
                | QueryKind::PositionsIntraday
                | QueryKind::PositionsCosts
                | QueryKind::PositionsDrawdown => {
                    note("query positions".into());
                    let rows = state.lock().unwrap().positions.clone();
                    out.push(answer(q.request_id, 0, QueryBody::Positions(rows), true));
                }
                QueryKind::Targets => {
                    let rows = state.lock().unwrap().targets.clone();
                    out.push(answer(q.request_id, 0, QueryBody::Targets(rows), true));
                }
                QueryKind::AccountCash => {
                    let rows = state.lock().unwrap().cash.clone();
                    out.push(answer(q.request_id, 0, QueryBody::Cash(rows), true));
                }
                QueryKind::AccountPnl | QueryKind::AccountPnlDrawdown => {
                    out.push(answer(q.request_id, 0, QueryBody::Pnl(Vec::new()), true));
                }
                QueryKind::RiskPlan | QueryKind::Tasks => out.push(answer(
                    q.request_id,
                    RejectCode::UnsupportedMessage.as_u16(),
                    QueryBody::Empty,
                    true,
                )),
                QueryKind::RepliesSinceSeq(_) => {
                    out.push(answer(q.request_id, 0, QueryBody::Replies(Vec::new()), true));
                }
                _ => out.push(answer(q.request_id, 0, QueryBody::Empty, true)),
            },
            Upstream::NewOrder(o) => {
                note(format!("new {} {:?} {} {}", o.symbol, o.side, o.price, o.qty));
                let queued = state.lock().unwrap().queue_new;
                let (snapshot, seq) = {
                    let mut s = state.lock().unwrap();
                    let id = s.next_order_id;
                    s.next_order_id += 1;
                    s.reply_seq += 1;
                    let status = if queued { OrdStatus::PendingNew } else { OrdStatus::New };
                    let mut snap = order_snapshot(id, &o.symbol, o.side, "1", o.qty, status);
                    (snap.ord_type, snap.tif, snap.price) = (o.ord_type, o.tif, o.price);
                    s.orders.push(snap.clone());
                    (snap, s.reply_seq)
                };
                if !queued {
                    let report = fix_report(&snapshot, ExecType::New, seq, 0, None);
                    let _ = outgoing.send(Push {
                        from: Some(me),
                        msg: report,
                    });
                }
                let mut status = status_of(&snapshot, o.client_ref);
                if let (true, Downstream::OrderStatus(st)) = (queued, &mut status) {
                    st.text = "queued release_at=2030-01-02T09:29:00+08:00 day=20300102".to_string();
                }
                let _ = outgoing.send(Push {
                    from: Some(me),
                    msg: status,
                });
            }
            Upstream::Cancel(c) => {
                note(format!("cancel {}", c.order_id));
                let (snapshot, seq) = {
                    let mut s = state.lock().unwrap();
                    s.reply_seq += 1;
                    let seq = s.reply_seq;
                    let found = s.orders.iter_mut().find(|o| o.order_id == c.order_id).map(|o| {
                        o.ord_status = OrdStatus::Canceled;
                        o.leaves_qty = 0;
                        o.clone()
                    });
                    (found, seq)
                };
                if let Some(snapshot) = snapshot {
                    let _ = outgoing.send(Push {
                        from: Some(me),
                        msg: fix_report(&snapshot, ExecType::Canceled, seq, 0, None),
                    });
                }
            }
            Upstream::Replace(r) => out.push(Downstream::Reject(Reject::new(
                RejectCode::ReplaceNotSupported,
                MsgType::Replace,
                r.client_ref,
                "replace not supported",
            ))),
            Upstream::MarketSubscribe(m) => {
                let symbols: Vec<&str> = m.items.iter().map(|i| i.symbol.as_str()).collect();
                note(format!(
                    "{} {}",
                    if m.replace { "replace" } else { "sub" },
                    symbols.join(",")
                ));
                if m.replace {
                    active.clear();
                }
                let limit = state.lock().unwrap().sub_limit;
                let (mut accepted, mut rejected) = (Vec::new(), Vec::new());
                for item in &m.items {
                    if limit == 0 || active.contains(item) || active.len() < limit {
                        active.insert(item.clone());
                        accepted.push(item.clone());
                    } else {
                        rejected.push(RejectedItem {
                            item: item.clone(),
                            reason: MarketRejectReason::ConnectionLimit.as_u8(),
                        });
                    }
                }
                {
                    let mut s = state.lock().unwrap();
                    s.max_active = s.max_active.max(active.len());
                }
                out.push(Downstream::SubscribeResponse(SubscribeResponse {
                    request_id: m.request_id,
                    status: 0,
                    active: active.iter().cloned().collect(),
                    rejected,
                }));
                out.extend(accepted.iter().map(|i| md_value(&i.symbol)));
            }
            Upstream::MarketUnsubscribe(m) => {
                if m.all {
                    note("unsub all".into());
                    active.clear();
                } else {
                    let symbols: Vec<&str> = m.items.iter().map(|i| i.symbol.as_str()).collect();
                    note(format!("unsub {}", symbols.join(",")));
                    for item in &m.items {
                        active.remove(item);
                    }
                }
                out.push(Downstream::SubscribeResponse(SubscribeResponse {
                    request_id: m.request_id,
                    status: 0,
                    active: active.iter().cloned().collect(),
                    rejected: Vec::new(),
                }));
            }
            Upstream::BarsRequest(b) => {
                note(format!("bars {}", b.symbol));
                let items = bars(b.from_us, b.to_us, b.cursor_us);
                let next_cursor_us = items.last().map_or(b.cursor_us, |x| x.bar_end_us);
                out.push(Downstream::BarsResponse(BarsResponse {
                    request_id: b.request_id,
                    result: 0,
                    bars: items,
                    next_cursor_us,
                    has_more: false,
                }));
            }
            Upstream::FillsRequest(r) => out.push(Downstream::FillsResponse(FillsResponse {
                request_id: r.request_id,
                result: 0,
                market: 2,
                symbol: r.symbol.clone(),
                items: Vec::new(),
                next_cursor: String::new(),
                has_more: false,
            })),
            Upstream::InstrumentsRequest(InstrumentsRequest { request_id, .. }) => {
                out.push(Downstream::Reject(Reject::new(
                    RejectCode::UnsupportedMessage,
                    MsgType::InstrumentsRequest,
                    request_id,
                    "unsupported message type",
                )));
            }
            Upstream::Heartbeat(h) => out.push(Downstream::Heartbeat(h)),
            _ => {}
        }
        for msg in &out {
            if io.send(msg).await.is_err() {
                return;
            }
        }
    }
}
