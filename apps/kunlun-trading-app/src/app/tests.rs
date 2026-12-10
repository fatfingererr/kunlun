//! The window state end to end through the bridge and the SDK, over real TLS verified with
//! a CA file, against an in-process fake gateway that speaks the client protocol.
//!
//! The fake answers `Query Orders` in two parts, assigns ClOrdIDs the way the account service
//! does, sends an order's `150=0` report before its `OrderStatus`, rejects one order and every
//! replace with a `Reject` echoing the request's `client_ref`, and cancels on request; the
//! test checks what the order list, report log, notices and login error end up showing. Order
//! [`QUEUED_ORDER_ID`] stands for an order another terminal of the account left in the account
//! service's off-hours queue: the fake answers `Query Order` for it with a `PendingNew` snapshot
//! and its cancel with the account-wide `canceled in queue` status, as the account service does.
//!
//! For market data the fake keeps each connection's symbols, answers a subscribe with the set
//! and the symbol's current value (a forming 09:45 bar of 2026-11-02), and answers a bar page
//! with the bars inside the requested range: on the range's last day 09:35 and 09:40 complete
//! and 09:45 forming, on each of the twenty weekdays before it (fewer while switched so) 09:35,
//! 11:30 and 15:00 complete, followed by two pushed values (the 09:45 bar of 2026-11-02
//! complete, a forming 09:50 bar), or, while switched so, with "unavailable" and nothing pushed. It records every market-data
//! request, every bar request (by the range's last day, and its range), every new order it accepts
//! (`new 600519 Sell 1690.00 200`) and cancel (`cancel 5`), and every connection end, can push a
//! value to every connection, and can drop its connections to make the client reconnect. The
//! chart's retries are driven with explicit times ([`TradingApp::sync_chart`]), so a 60-second
//! interval takes no waiting.
//!
//! For the positions tab the fake answers the positions, targets, cash and account PnL queries with
//! the rows a test gives it ([`FakeServer`]), or with a status, or not at all; the positions with
//! their matched fills, rounds and drawdowns, or, playing a server that predates them, without them
//! ([`PositionsBody`]), the account's PnL with its drawdown windows or without them ([`PnlBody`]),
//! and it keeps the kind of every positions and account PnL query. It can leave `Query Orders`
//! unanswered or add other terminals' orders to it, refuses subscriptions beyond a per-connection
//! limit with `connection_limit` (and sends no value for them), and answers a target change as a
//! test asks ([`TargetAnswer`]: the target asked for, a conflict with a given row, a status, a
//! `Reject` with or without the request ID, nothing) and a new order as well ([`OrderAnswer`]:
//! accepted, rejected with a code and a text, nothing). It answers the risk plan query
//! ([`PlanAnswer`]) with a plan, a status (`4004` unless a test says otherwise, as a server without
//! risk control) or nothing, and the tasks query ([`TaskAnswer`]) likewise with a list of tasks. It
//! records those queries (`query positions`, `query targets`, `query cash`, `query pnl`,
//! `query plan`, `query tasks`, `query orders`) and target changes (`target set 600519 buy
//! 300000000 base_rev=0`, ` note=…` after a note) with the other requests.
//!
//! For system announcements the fake pushes the notifications a test gives it, and sends the
//! messages a test sets right after every accepted login, as kunlun-dispatch sends the
//! announcements in effect ([`FakeServer::login_pushes`]); a test stops the fake to play a
//! maintenance.
//!
//! For the instrument master the fake rejects `0x23` with `4004` unless a test gives it a master
//! ([`InstrumentsAnswer`]): then it answers the head and pages of three rows held to the revision,
//! `changed` for another revision and `not_found` without a ready day, as data does through the
//! gateway. It records each request (`instruments day=0 rev=0 cursor= limit=1`). The positions tab's schedule and the target
//! dialog's timeout are driven with explicit times as well ([`TradingApp::sync_positions`],
//! [`TradingApp::sync_target_dialog`]).

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use chrono::{Datelike, Weekday};
use futures::{SinkExt, StreamExt};
use kunlun_client::i18n::describe_reject_code;
use kunlun_client::{
    Amount, CashSnapshot, Ccy, ClientError, Describe, DrawdownEnded, DrawdownTrack, DrawdownWindow, IntradayFigures,
    Lang, LevelBound, LimitInput, MarkKind, Market, NewOrderRequest, OrdStatus, PnlAmounts, PnlDrawdown, PnlSnapshot,
    PositionCosts, PositionDrawdown, PositionIntraday, PositionSnapshot, Price, ReplaceChange, RiskChanged, RiskDay,
    RiskMode, RiskPlan, RiskPlanHeader, RoundCosts, SettingSource, Side, TargetRequest, TargetSnapshot, TargetSource,
    TaskChanged, TaskEntry, TaskStatus, Tasks, TradeClass,
};
use kunlun_common::data_query::instrument::InstrumentsResult;
use kunlun_common::data_query::BarsResult;
use kunlun_common::engine::{ExecReport as FixReport, ExecType};
use kunlun_common::error::RejectCode;
use kunlun_common::fix_protocol::dialect::{encode_exec_report, Header};
use kunlun_common::instrument::wire::InstrumentItem;
use kunlun_common::instrument::DayStatus;
use kunlun_common::market::Exchange;
use kunlun_common::order_types::{OrdType, TimeInForce};
use kunlun_common::tls_cert::{generate_ca, issue_server_cert};
use kunlun_common::wire::client::{
    BarItem, BarsResponse, Credential, Downstream, ExecReport, FillItem, FillsResponse,
    InstrumentsRequest as WireInstrumentsRequest, InstrumentsResponse, LoginResponse, MarketData, MarketItem,
    MarketRejectReason, MarketState, MsgType, OrderSnapshot, OrderStatus, QueryBody, QueryKind, QueryResponse, Reject,
    RejectedItem, ReplyRecord, ServerCodec, SubscribeResponse, Upstream,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{broadcast, watch};
use tokio_util::codec::Framed;

use super::{
    Conn, Feedback, SideTab, Tab, TradingApp, CHART_MIN_HEIGHT, TABS_HEIGHT, TABS_MIN_HEIGHT, TLS_COOLDOWN_US,
};
use crate::config::{AppConfig, CaCheck, ConnProblem, ConnectionConfig};
use crate::i18n::texts;
use crate::model::amend::{AmendStage, AmendStop};
use crate::model::bar_cache::{load_days, BarCache};
use crate::model::chart::{
    day_text, weekdays_back, window_days, ChartLoad, ChartViewport, LoadFailure, TradingAxis, WINDOW_DEBOUNCE_US,
};
use crate::model::chart_objects::{
    Anchor as ObjectAnchor, ArrowDir, ChartObject, DrawTool, Geometry, Gesture, LineStyle, ObjectEvent, ObjectStyle,
    TextAlign,
};
use crate::model::cost_line::DayCosts;
use crate::model::drawdown::{AccountWindow, DrawdownLine, DrawdownNode, DrawdownStatus, DrawdownView};
use crate::model::fill_marks::{history_start, HISTORY_AHEAD_US};
use crate::model::input::{CancelForm, ChangeKind as ReplaceKind, OrderForm, ReplaceForm};
use crate::model::lots::{is_cna, qty_text};
use crate::model::market::{bar_time_label, MarketWatch, PriceLine, DEBOUNCE_US};
use crate::model::notices::NoticeKind;
use crate::model::orders::OrderFilter;
use crate::model::positions::{
    cny_cash, ended_today, held_rows, plan_rows, rows, shanghai_day, shows_today, totals_with, weights, LivePrices,
    PositionsState, PriceSource, QueryFailure, RefreshKind, QUERY_TIMEOUT_US, REFRESH_PERIOD_US, TRADE_FIRST_US,
    TRADE_SECOND_US,
};
use crate::model::reports::ReportFilter;
use crate::model::risk::tests::{market_item, pool, symbol};
use crate::model::screenshot::{ShotAction, ShotTarget};
use crate::model::target_dialog::{Blocked, ChangeKind, TargetOutcome};
use crate::model::targets::TargetView;
use crate::model::tasks::tests::{building, reducing, tasks as task_list};
use crate::model::tasks::{TaskFailure, TaskNoticeKind, TaskState};
use crate::model::ticket::{sell_cap, PctOff, ShortMove, Ticket, TicketKind};
use crate::model::timefmt::{date_minute, now_us};
use crate::model::volume_profile::VpParams;
use crate::model::volume_tone::Tone;
use crate::model::working::{both_sides, same_and_opposite, PENDING_TTL_US};
use crate::ui::chart::{days_loaded, placeholder_note, segment_line, title as chart_title, tone_text};
use crate::ui::notices::{message, notices_csv};
use crate::ui::order_summary;
use crate::ui::plan::done_hover;
use crate::ui::positions::{
    buttons, drawdown_cells, failure_text, last_hover, last_price_text, last_text, summary_cells, target_block, RowEnv,
};
use crate::ui::screenshot::{
    self as shots, Failure as ShotFailure, Outcome as ShotOutcome, REPLY_TIMEOUT_S, WAIT_FRAMES,
};
use crate::ui::status_bar::instrument_line;
use crate::ui::target_dialog::outcome_text;
use crate::ui::trade_ticket::{cash_text, order_line, risk_text};

const ACCOUNT: &str = "A0010000001";
const PASSWORD: &str = "gui-test-pw";
const SESSION_ID: u64 = 77;
const ORDER_ID: u64 = 9;
const SNAPSHOT_ORDER_ID: u64 = 5;
const REJECTED_QTY: u64 = 13;
/// The order ID of a new order the fake rejects with an `OrderStatus '8'`.
const REFUSED_ORDER_ID: u64 = 31;
/// The order waiting in the off-hours queue, and its ClOrdID.
const QUEUED_ORDER_ID: u64 = 900;
const QUEUED_CL: &str = "Nrcrr9idbTq1";
/// Text of the queued status of a release on Thursday 2026-11-05 at 09:29 Shanghai time.
const QUEUED_TEXT: &str = "queued release_at=2026-11-05T09:29:00+08:00 day=20261105";
/// ClOrdIDs the fake assigns: the snapshot's order, the accepted order, and its cancel.
const SNAPSHOT_CL: &str = "Nrcrr9idbTa1";
const ORDER_CL: &str = "Nrcrr9idbTdz";
const CANCEL_CL: &str = "Crcrr9idbTe0";
const T0: i64 = 1_793_275_200_000_000;
/// Trading day of the fake's market data, and its 09:30 in UTC microseconds.
const MD_DAY: u32 = 20_261_102;
const MD_OPEN: i64 = 1_793_583_000_000_000;
const MINUTE: i64 = 60_000_000;
/// Weekdays before a requested range's last day on which the fake has bars, unless switched to
/// fewer.
const HISTORY_DAYS: usize = 20;
/// Ends of the fake's bars on those days, in minutes after 09:30: 09:35, 11:30 and 15:00.
const HISTORY_ENDS: [i64; 3] = [5, 120, 330];
/// Days the chart shows with the fake's bars at first: the five days viewed and a margin of two,
/// the seven weekdays up to the market-data day. The two weekdays before them are warm-up days;
/// the fake's older days are not kept.
const MD_SHOWN: [u32; 7] = [
    20_261_023, 20_261_026, 20_261_027, 20_261_028, 20_261_029, 20_261_030, MD_DAY,
];

/// What the fake gateway saw: market-data requests (`sub X`, `replace X`, `unsub X`, `unsub
/// all`), bar requests (`bars X YYYY-MM-DD`, the range's last day), queries of the day's orders
/// and of the positions and plan tabs (`query orders`, `query positions`, `query targets`, `query
/// cash`, `query plan`),
/// target changes (`target set X buy 300000000 base_rev=0`), and connection ends (`end`), in
/// order.
type Seen = Arc<Mutex<Vec<String>>>;

/// What the fake answers to the positions tab and how it treats subscriptions.
#[derive(Default)]
struct FakeServer {
    /// Rows of the positions answer
    positions: Vec<PositionSnapshot>,
    /// The fills of the day matched of each row of the positions answer (none beyond its end)
    intraday: Vec<Option<IntradayFigures>>,
    /// The round of each row of the positions answer (none beyond its end)
    rounds: Vec<Option<RoundCosts>>,
    /// The drawdown of each row of the positions answer (none beyond its end)
    drawdowns: Vec<DrawdownTrack>,
    /// The body that answers the positions query: a server that predates the drawdowns, the
    /// rounds or the matched fills answers without them
    positions_body: PositionsBody,
    /// The kind of every positions query answered, in order
    positions_kinds: Vec<QueryKind>,
    /// Rows of the account PnL answer
    pnl: Vec<PnlSnapshot>,
    /// The account's drawdown window of each row of the account PnL answer (none beyond its end)
    pnl_drawdowns: Vec<Option<DrawdownWindow>>,
    /// The body that answers the account PnL query: a server that predates the windows answers
    /// the rows alone
    pnl_body: PnlBody,
    /// Status of the account PnL answer; an answer with a status has no rows
    pnl_status: u16,
    /// The kind of every account PnL query answered, in order
    pnl_kinds: Vec<QueryKind>,
    /// Rows of the targets answer
    targets: Vec<TargetSnapshot>,
    /// Rows of the cash answer
    cash: Vec<CashSnapshot>,
    /// Status of the positions, targets and cash answers; an answer with a status has no rows
    status: [u16; 3],
    /// The positions query is not answered
    hold_positions: bool,
    /// `Query Orders` is not answered
    hold_orders: bool,
    /// Symbols one connection may subscribe; 0: any number
    sub_limit: usize,
    /// How a target change is answered
    target_answer: TargetAnswer,
    /// How a new order is answered
    new_orders: OrderAnswer,
    /// Orders of other terminals the `Query Orders` answer adds
    extra_orders: Vec<OrderSnapshot>,
    /// How the risk plan query is answered
    plan: PlanAnswer,
    /// How the tasks query is answered
    tasks: TaskAnswer,
    /// How a page of the instrument master is answered
    instruments: InstrumentsAnswer,
    /// The symbol and the range of every bar request answered, in order
    bar_ranges: Vec<(String, i64, i64)>,
    /// Messages sent right after an accepted login, before anything else, as kunlun-dispatch sends
    /// the system announcements in effect
    login_pushes: Vec<Downstream>,
    /// The day's reports the account service keeps, answering `Query RepliesSinceSeq`
    replies: Vec<ReplyRecord>,
    /// The fill history, by symbol, answering `FillsRequest` in one page
    fills: Vec<(String, FillItem)>,
}

/// The body the fake answers the positions query (query kind 5, argument 3) with.
#[derive(Clone, Copy, Default)]
enum PositionsBody {
    /// The positions with their matched fills, their rounds and their drawdowns (body 12)
    #[default]
    Drawdown,
    /// The positions with their matched fills and their rounds (body 11)
    Costs,
    /// The positions with their matched fills (body 9)
    Intraday,
    /// The positions alone (body 3), as a server that predates the drawdowns answers argument 3
    Plain,
}

/// The body the fake answers the account PnL query (query kind 6, argument 1) with.
#[derive(Clone, Copy, Default)]
enum PnlBody {
    /// The rows with the account's drawdown windows (body 13)
    #[default]
    Drawdown,
    /// The rows alone (body 4), as a server that predates the windows
    Plain,
}

/// How the fake answers a page of the instrument master.
#[derive(Clone, Default)]
enum InstrumentsAnswer {
    /// A `Reject 4004`, as a server without the instrument master
    #[default]
    NotServed,
    /// Pages of this master
    Master(FakeMaster),
}

/// The instrument master the fake pages.
#[derive(Clone)]
struct FakeMaster {
    /// The newest ready day; 0 for none
    day: u32,
    rev: u32,
    /// The newest stored day and its state
    latest: (u32, DayStatus),
    /// The rows, in code order
    items: Vec<InstrumentItem>,
}

impl FakeMaster {
    /// Rows a page holds when the request lets the server choose.
    const PAGE_ROWS: usize = 3;

    /// The master of `day` at `rev`, the newest stored day and ready.
    fn ready(day: u32, rev: u32, items: Vec<InstrumentItem>) -> Self {
        FakeMaster {
            day,
            rev,
            latest: (day, DayStatus::Ready),
            items,
        }
    }

    /// The answer to `r`.
    fn page(&self, r: &WireInstrumentsRequest) -> InstrumentsResponse {
        let base = InstrumentsResponse {
            request_id: r.request_id,
            result: InstrumentsResult::Ok.as_u8(),
            market: 2,
            trading_day: self.day,
            rev: self.rev,
            phase: 2,
            total: self.items.len() as u32,
            latest_day: self.latest.0,
            latest_status: self.latest.1.as_u8(),
            published_us: 1,
            px_scale: 2,
            items: Vec::new(),
            next_cursor: String::new(),
            has_more: false,
        };
        if self.day == 0 {
            return InstrumentsResponse {
                result: InstrumentsResult::NotFound.as_u8(),
                trading_day: 0,
                rev: 0,
                phase: 0,
                total: 0,
                published_us: 0,
                ..base
            };
        }
        if r.rev != 0 && r.rev != self.rev {
            return InstrumentsResponse {
                result: InstrumentsResult::Changed.as_u8(),
                ..base
            };
        }
        let rows = if r.limit == 0 {
            Self::PAGE_ROWS
        } else {
            usize::from(r.limit)
        };
        let after: Vec<&InstrumentItem> = self
            .items
            .iter()
            .filter(|i| i.symbol.as_str() > r.cursor.as_str())
            .collect();
        let items: Vec<InstrumentItem> = after.iter().take(rows).map(|i| (*i).clone()).collect();
        let next_cursor = items.last().map_or_else(|| r.cursor.clone(), |i| i.symbol.clone());
        InstrumentsResponse {
            has_more: after.len() > items.len(),
            items,
            next_cursor,
            ..base
        }
    }
}

/// How the fake answers the tasks query.
#[derive(Clone, Default)]
enum TaskAnswer {
    /// Status 4004: the server provides no tasks
    #[default]
    NotServed,
    /// This list
    Tasks(Tasks),
    /// This status, without a list
    Status(u16),
    /// No answer
    Hold,
}

/// How the fake answers the risk plan query.
#[derive(Clone, Default)]
enum PlanAnswer {
    /// Status 4004: the server provides no risk control
    #[default]
    NotServed,
    /// This plan
    Plan(RiskPlan),
    /// This status, without a plan
    Status(u16),
}

/// How the fake answers a target change.
#[derive(Clone, Default)]
enum TargetAnswer {
    /// Status 0 with the target asked for at the next version; the targets answer has it from then on
    #[default]
    Apply,
    /// Status 5013 with this row
    Conflict(TargetSnapshot),
    /// This status, without a row
    Status(u16),
    /// A `Reject` of this code with the change's request ID, as dispatch refuses a change
    Reject(u16),
    /// A `Reject 4004` without a request ID, as a server that does not know target changes
    Unknown,
    /// No answer
    Hold,
}

/// How the fake answers a new order (one of [`REJECTED_QTY`] is always rejected with 6001).
#[derive(Clone, Copy, Default)]
enum OrderAnswer {
    /// Its `150=0` report, then its `OrderStatus`
    #[default]
    Accept,
    /// An `OrderStatus '8'` with this code
    Reject(u16),
    /// An `OrderStatus '8'` with this code and text
    Refuse(u16, &'static str),
    /// No answer
    Hold,
}

type Server = Arc<Mutex<FakeServer>>;

struct FakeGateway {
    addr: String,
    ca_pem: String,
    seen: Seen,
    server: Server,
    drops: watch::Sender<u32>,
    unavailable: Arc<AtomicBool>,
    history: Arc<AtomicUsize>,
    pushes: broadcast::Sender<Downstream>,
    _rt: tokio::runtime::Runtime,
}

impl FakeGateway {
    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }

    /// Market-data requests only.
    fn market_requests(&self) -> Vec<String> {
        self.seen()
            .into_iter()
            .filter(|s| {
                ![
                    "bars ",
                    "query ",
                    "target ",
                    "instruments ",
                    "fills ",
                    "new ",
                    "cancel ",
                ]
                .iter()
                .any(|p| s.starts_with(p))
                    && s != "end"
            })
            .collect()
    }

    /// How many times `entry` was seen.
    fn count(&self, entry: &str) -> usize {
        self.seen().iter().filter(|s| *s == entry).count()
    }

    /// Changes what the fake answers to the positions tab.
    fn set(&self, change: impl FnOnce(&mut FakeServer)) {
        change(&mut self.server.lock().unwrap());
    }

    /// The kind of every positions query answered, in order.
    fn positions_kinds(&self) -> Vec<QueryKind> {
        self.server.lock().unwrap().positions_kinds.clone()
    }

    /// The kind of every account PnL query answered, in order.
    fn pnl_kinds(&self) -> Vec<QueryKind> {
        self.server.lock().unwrap().pnl_kinds.clone()
    }

    /// Closes every open connection.
    fn drop_connections(&self) {
        self.drops.send_modify(|n| *n += 1);
    }

    /// Answers bar requests with "unavailable" (or normally again).
    fn bars_unavailable(&self, on: bool) {
        self.unavailable.store(on, Ordering::SeqCst);
    }

    /// Has bars on `days` weekdays before a requested range's last day.
    fn history_days(&self, days: usize) {
        self.history.store(days, Ordering::SeqCst);
    }

    /// Sends `msg` on every open connection.
    fn push(&self, msg: Downstream) {
        let _ = self.pushes.send(msg);
    }

    /// Instrument master requests seen.
    fn instrument_requests(&self) -> Vec<String> {
        self.seen()
            .into_iter()
            .filter(|s| s.starts_with("instruments "))
            .collect()
    }

    /// Bar requests seen for `symbol`.
    /// The ranges of the bar requests of `symbol` answered, in order.
    fn bar_ranges(&self, symbol: &str) -> Vec<(i64, i64)> {
        self.server
            .lock()
            .unwrap()
            .bar_ranges
            .iter()
            .filter(|(s, _, _)| s == symbol)
            .map(|(_, a, b)| (*a, *b))
            .collect()
    }

    fn bar_loads(&self, symbol: &str) -> usize {
        let prefix = format!("bars {symbol} ");
        self.seen().iter().filter(|s| s.starts_with(&prefix)).count()
    }
}

fn start_gateway() -> FakeGateway {
    let ca = generate_ca("kunlun-trading-app test CA", 2).unwrap();
    // The client verifies the host of the address it dials, so the loopback IP must be listed.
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
    let server = Server::default();
    let (drops, _) = watch::channel(0u32);
    let unavailable = Arc::new(AtomicBool::new(false));
    let history = Arc::new(AtomicUsize::new(HISTORY_DAYS));
    let (pushes, _) = broadcast::channel(16);
    let (log, state, drop_tx, off, depth, push_tx) = (
        seen.clone(),
        server.clone(),
        drops.clone(),
        unavailable.clone(),
        history.clone(),
        pushes.clone(),
    );
    rt.spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            let (log, state, drop_rx, off, depth, push_rx) = (
                log.clone(),
                state.clone(),
                drop_tx.subscribe(),
                off.clone(),
                depth.clone(),
                push_tx.subscribe(),
            );
            tokio::spawn(async move {
                if let Ok(tls) = acceptor.accept(tcp).await {
                    serve(
                        Framed::new(tls, ServerCodec),
                        &log,
                        &state,
                        drop_rx,
                        &off,
                        &depth,
                        push_rx,
                    )
                    .await;
                    log.lock().unwrap().push("end".into());
                }
            });
        }
    });
    FakeGateway {
        addr,
        ca_pem: ca.cert_pem,
        seen,
        server,
        drops,
        unavailable,
        history,
        pushes,
        _rt: rt,
    }
}

fn px(mantissa: i64) -> Price {
    Price::new(mantissa, 2).unwrap()
}

/// A bar of the fake's market-data day ending `end_min` minutes after 09:30.
fn md_bar(end_min: i64, close: i64, is_final: bool) -> BarItem {
    BarItem {
        bar_end_us: MD_OPEN + end_min * MINUTE,
        open: px(170_000),
        high: px(close.max(170_000)),
        low: px(close.min(170_000)),
        close: px(close),
        volume: 1_000,
        is_final,
    }
}

/// The fake's bars for a range ending at `to_us` (15:00 of a day): 09:35 and 09:40 complete and,
/// with `forming`, 09:45 forming on that day, and the [`HISTORY_ENDS`] bars, complete, on each
/// of the `history` weekdays before it, their closes below 1700.00.
fn fake_bars(to_us: i64, forming: bool, history: usize) -> Vec<BarItem> {
    let open = to_us - 330 * MINUTE;
    let mut days = Vec::new();
    let mut at = open;
    while days.len() < history {
        at -= 1_440 * MINUTE;
        let weekday = kunlun_client::utc_to_market_local(Market::CnA, at).map(|t| t.weekday());
        if !matches!(weekday, Some(Weekday::Sat | Weekday::Sun)) {
            days.push(at);
        }
    }
    let mut bars: Vec<BarItem> = days
        .iter()
        .rev()
        .zip(0..)
        .flat_map(|(day, k)| {
            HISTORY_ENDS.map(|end| BarItem {
                bar_end_us: day + end * MINUTE,
                ..md_bar(end, 169_000 + k * 10, true)
            })
        })
        .collect();
    let on_day = |end_min: i64, close: i64, is_final: bool| BarItem {
        bar_end_us: open + end_min * MINUTE,
        ..md_bar(end_min, close, is_final)
    };
    bars.extend([on_day(5, 170_500, true), on_day(10, 170_800, true)]);
    if forming {
        bars.push(on_day(15, 170_900, false));
    }
    bars
}

/// A pushed value of `symbol` made of `bar`, fresh for an hour from now.
fn md_value(symbol: &str, bar: &BarItem) -> Downstream {
    Downstream::MarketData(MarketData {
        market: Market::CnA,
        symbol: symbol.into(),
        trading_day: MD_DAY,
        period_s: 300,
        bar_end_us: bar.bar_end_us,
        open: bar.open,
        high: bar.high,
        low: bar.low,
        close: bar.close,
        volume: bar.volume,
        is_final: bar.is_final,
        prev_close: Some(px(170_000)),
        fresh_until_us: now_us() as i64 + 3_600_000_000,
        state: MarketState::Open.as_u8(),
    })
}

fn fix(order_id: u64, cl: &str, orig: Option<&str>, exec_type: ExecType, ord_status: OrdStatus, seq: u64) -> Bytes {
    let er = fix_report(order_id, cl, orig, exec_type, ord_status, seq);
    Bytes::from(encode_exec_report(
        &er,
        &Header::for_market(Market::Fx, "KUNLUN-ORD", seq, false, T0),
    ))
}

/// A report of the fake's EURUSD buy order of 1,000 at 1.08345, nothing filled.
fn fix_report(
    order_id: u64,
    cl: &str,
    orig: Option<&str>,
    exec_type: ExecType,
    ord_status: OrdStatus,
    seq: u64,
) -> FixReport {
    FixReport {
        exec_id: format!("F20261029{seq:010}"),
        order_id,
        full_account: ACCOUNT.parse().unwrap(),
        client_order_id: cl.into(),
        orig_client_order_id: orig.map(str::to_string),
        market: Market::Fx,
        exchange: None,
        symbol: "EURUSD".into(),
        side: Side::Buy,
        ord_type: OrdType::Limit,
        tif: TimeInForce::Day,
        exec_type,
        ord_status,
        order_qty: 1_000,
        price: Some(Price::new(108_345, 5).unwrap()),
        last_qty: 0,
        last_px: None,
        cum_qty: 0,
        leaves_qty: if ord_status.is_terminal() { 0 } else { 1_000 },
        avg_px: None,
        text: None,
        ord_rej_reason: None,
        transact_time_us: T0 + (seq as i64) * 1_000,
    }
}

async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
    mut io: Framed<S, ServerCodec>,
    seen: &Seen,
    server: &Mutex<FakeServer>,
    mut drops: watch::Receiver<u32>,
    unavailable: &AtomicBool,
    history: &AtomicUsize,
    mut pushes: broadcast::Receiver<Downstream>,
) {
    let fa = ACCOUNT.parse().unwrap();
    let mut active: BTreeSet<MarketItem> = BTreeSet::new();
    let note = |s: String| seen.lock().unwrap().push(s);
    let Some(Ok(Upstream::Login(login))) = io.next().await else {
        return;
    };
    let accepted = matches!(&login.credential, Credential::Password(pw) if pw == PASSWORD);
    let answer = LoginResponse {
        accepted,
        reject_code: if accepted { 0 } else { RejectCode::LoginFailed.as_u16() },
        full_account: fa,
        session_id: if accepted { SESSION_ID } else { 0 },
        server_time_ms: 1,
        text: if accepted {
            "login ok".into()
        } else {
            "login failed".into()
        },
    };
    let _ = io.send(&Downstream::LoginResponse(answer)).await;
    if !accepted {
        return;
    }
    let replay = server.lock().unwrap().login_pushes.clone();
    for msg in &replay {
        if io.send(msg).await.is_err() {
            return;
        }
    }
    let mut seq = 0u64;
    loop {
        let up = tokio::select! {
            up = io.next() => up,
            _ = drops.changed() => return,
            Ok(msg) = pushes.recv() => {
                if io.send(&msg).await.is_err() {
                    return;
                }
                continue;
            }
        };
        let Some(Ok(up)) = up else {
            return;
        };
        let mut out = Vec::new();
        match up {
            Upstream::Query(q) if q.kind == QueryKind::Orders && server.lock().unwrap().hold_orders => {
                note("query orders".into());
            }
            Upstream::Query(q) if q.kind == QueryKind::Orders => {
                note("query orders".into());
                let snapshot = OrderSnapshot {
                    order_id: SNAPSHOT_ORDER_ID,
                    client_order_id: SNAPSHOT_CL.into(),
                    market: Market::CnA,
                    symbol: "600519".into(),
                    side: Side::Sell,
                    ord_type: OrdType::Limit,
                    tif: TimeInForce::Day,
                    price: Price::new(168_800, 2).unwrap(),
                    qty: 200,
                    cum_qty: 0,
                    leaves_qty: 200,
                    ord_status: OrdStatus::New,
                    updated_us: 1,
                    avg_px: None,
                };
                let part = |is_last, body| {
                    Downstream::QueryResponse(QueryResponse {
                        request_id: q.request_id,
                        is_last,
                        status: 0,
                        body,
                    })
                };
                let mut orders = vec![snapshot];
                orders.extend(server.lock().unwrap().extra_orders.iter().cloned());
                out.push(part(false, QueryBody::Orders(orders)));
                out.push(part(true, QueryBody::Empty));
            }
            Upstream::Query(q) if q.kind == QueryKind::Order(QUEUED_ORDER_ID) => {
                let snapshot = OrderSnapshot {
                    order_id: QUEUED_ORDER_ID,
                    client_order_id: QUEUED_CL.into(),
                    market: Market::CnA,
                    symbol: "600519".into(),
                    side: Side::Buy,
                    ord_type: OrdType::Limit,
                    tif: TimeInForce::Day,
                    price: Price::new(168_800, 2).unwrap(),
                    qty: 300,
                    cum_qty: 0,
                    leaves_qty: 300,
                    ord_status: OrdStatus::PendingNew,
                    updated_us: 1,
                    avg_px: None,
                };
                out.push(Downstream::QueryResponse(QueryResponse {
                    request_id: q.request_id,
                    is_last: true,
                    status: 0,
                    body: QueryBody::Orders(vec![snapshot]),
                }));
            }
            Upstream::Cancel(c) if c.order_id == QUEUED_ORDER_ID => {
                out.push(Downstream::OrderStatus(queue_status(
                    QUEUED_ORDER_ID,
                    OrdStatus::Canceled,
                    0,
                    "canceled in queue",
                )));
            }
            Upstream::NewOrder(o) if o.qty == REJECTED_QTY => {
                out.push(Downstream::Reject(Reject::new(
                    RejectCode::RateLimited,
                    MsgType::NewOrder,
                    o.client_ref,
                    "rate limited",
                )));
            }
            Upstream::NewOrder(o) if !matches!(server.lock().unwrap().new_orders, OrderAnswer::Accept) => {
                let refusal = match server.lock().unwrap().new_orders {
                    OrderAnswer::Reject(code) => Some((code, "risk rejected")),
                    OrderAnswer::Refuse(code, text) => Some((code, text)),
                    OrderAnswer::Accept | OrderAnswer::Hold => None,
                };
                if let Some((code, text)) = refusal {
                    let status = OrderStatus {
                        full_account: fa,
                        order_id: REFUSED_ORDER_ID,
                        client_order_id: "Nrcrr9idbTr1".into(),
                        client_ref: o.client_ref,
                        ord_status: OrdStatus::Rejected,
                        reject_code: code,
                        ts_us: 1,
                        text: text.into(),
                    };
                    out.push(Downstream::OrderStatus(status));
                }
            }
            Upstream::NewOrder(o) => {
                note(format!("new {} {:?} {} {}", o.symbol, o.side, o.price, o.qty));
                // The report overtakes the order status, as it may on the real system.
                seq += 1;
                out.push(Downstream::ExecReport(ExecReport {
                    reply_seq: seq,
                    full_account: fa,
                    fix: fix(ORDER_ID, ORDER_CL, None, ExecType::New, OrdStatus::New, seq),
                }));
                out.push(Downstream::OrderStatus(OrderStatus {
                    full_account: fa,
                    order_id: ORDER_ID,
                    client_order_id: ORDER_CL.into(),
                    client_ref: o.client_ref,
                    ord_status: OrdStatus::New,
                    reject_code: 0,
                    ts_us: 1,
                    text: String::new(),
                }));
            }
            Upstream::Cancel(c) => {
                note(format!("cancel {}", c.order_id));
                seq += 1;
                let report = fix(
                    c.order_id,
                    CANCEL_CL,
                    Some(ORDER_CL),
                    ExecType::Canceled,
                    OrdStatus::Canceled,
                    seq,
                );
                out.push(Downstream::ExecReport(ExecReport {
                    reply_seq: seq,
                    full_account: fa,
                    fix: report,
                }));
            }
            Upstream::Replace(r) => {
                out.push(Downstream::Reject(Reject::new(
                    RejectCode::ReplaceNotSupported,
                    MsgType::Replace,
                    r.client_ref,
                    "replace not supported",
                )));
            }
            Upstream::Query(q) if matches!(q.kind, QueryKind::AccountPnl | QueryKind::AccountPnlDrawdown) => {
                let mut s = server.lock().unwrap();
                note("query pnl".into());
                s.pnl_kinds.push(q.kind);
                let rows = |s: &FakeServer| {
                    s.pnl
                        .iter()
                        .enumerate()
                        .map(|(i, p)| PnlDrawdown {
                            pnl: p.clone(),
                            drawdown: s.pnl_drawdowns.get(i).copied().flatten(),
                        })
                        .collect()
                };
                let body = match (s.pnl_status, q.kind, s.pnl_body) {
                    (0, QueryKind::AccountPnlDrawdown, PnlBody::Drawdown) => QueryBody::PnlDrawdown(rows(&s)),
                    (0, ..) => QueryBody::Pnl(s.pnl.clone()),
                    _ => QueryBody::Empty,
                };
                out.push(Downstream::QueryResponse(QueryResponse {
                    request_id: q.request_id,
                    is_last: true,
                    status: s.pnl_status,
                    body,
                }));
            }
            Upstream::Query(q)
                if matches!(
                    q.kind,
                    QueryKind::Positions
                        | QueryKind::PositionsIntraday
                        | QueryKind::PositionsCosts
                        | QueryKind::PositionsDrawdown
                        | QueryKind::Targets
                        | QueryKind::AccountCash
                ) =>
            {
                let mut s = server.lock().unwrap();
                let (name, i) = match q.kind {
                    QueryKind::Positions
                    | QueryKind::PositionsIntraday
                    | QueryKind::PositionsCosts
                    | QueryKind::PositionsDrawdown => ("positions", 0),
                    QueryKind::Targets => ("targets", 1),
                    _ => ("cash", 2),
                };
                note(format!("query {name}"));
                if i == 0 {
                    s.positions_kinds.push(q.kind);
                }
                if !(i == 0 && s.hold_positions) {
                    let status = s.status[i];
                    let intraday = |s: &FakeServer| {
                        s.positions
                            .iter()
                            .enumerate()
                            .map(|(i, p)| PositionIntraday {
                                position: p.clone(),
                                intraday: s.intraday.get(i).copied().flatten(),
                            })
                            .collect()
                    };
                    let costs = |s: &FakeServer| {
                        s.positions
                            .iter()
                            .enumerate()
                            .map(|(i, p)| PositionCosts {
                                position: p.clone(),
                                intraday: s.intraday.get(i).copied().flatten(),
                                round: s.rounds.get(i).copied().flatten(),
                            })
                            .collect::<Vec<_>>()
                    };
                    let drawdowns = |s: &FakeServer| {
                        costs(s)
                            .into_iter()
                            .enumerate()
                            .map(|(i, c)| PositionDrawdown {
                                position: c.position,
                                intraday: c.intraday,
                                round: c.round,
                                drawdown: s.drawdowns.get(i).copied().unwrap_or_default(),
                            })
                            .collect()
                    };
                    let body = match (i, q.kind, s.positions_body) {
                        _ if status != 0 => QueryBody::Empty,
                        (0, QueryKind::PositionsDrawdown, PositionsBody::Drawdown) => {
                            QueryBody::PositionsDrawdown(drawdowns(&s))
                        }
                        (0, QueryKind::PositionsDrawdown, PositionsBody::Costs)
                        | (0, QueryKind::PositionsCosts, PositionsBody::Drawdown | PositionsBody::Costs) => {
                            QueryBody::PositionsCosts(costs(&s))
                        }
                        (0, QueryKind::PositionsDrawdown | QueryKind::PositionsCosts, PositionsBody::Intraday)
                        | (0, QueryKind::PositionsIntraday, _) => QueryBody::PositionsIntraday(intraday(&s)),
                        (0, ..) => QueryBody::Positions(s.positions.clone()),
                        (1, ..) => QueryBody::Targets(s.targets.clone()),
                        _ => QueryBody::Cash(s.cash.clone()),
                    };
                    out.push(Downstream::QueryResponse(QueryResponse {
                        request_id: q.request_id,
                        is_last: true,
                        status,
                        body,
                    }));
                }
            }
            Upstream::Query(q) if q.kind == QueryKind::RiskPlan => {
                note("query plan".into());
                let status = |status: u16| {
                    Downstream::QueryResponse(QueryResponse {
                        request_id: q.request_id,
                        is_last: true,
                        status,
                        body: QueryBody::Empty,
                    })
                };
                match server.lock().unwrap().plan.clone() {
                    PlanAnswer::NotServed => out.push(status(RejectCode::UnsupportedMessage.as_u16())),
                    PlanAnswer::Status(code) => out.push(status(code)),
                    PlanAnswer::Plan(plan) => {
                        out.extend(plan.answer(q.request_id).into_iter().map(Downstream::QueryResponse))
                    }
                }
            }
            Upstream::Query(q) if q.kind == QueryKind::Tasks => {
                note("query tasks".into());
                let status = |status: u16| {
                    Downstream::QueryResponse(QueryResponse {
                        request_id: q.request_id,
                        is_last: true,
                        status,
                        body: QueryBody::Empty,
                    })
                };
                match server.lock().unwrap().tasks.clone() {
                    TaskAnswer::NotServed => out.push(status(RejectCode::UnsupportedMessage.as_u16())),
                    TaskAnswer::Status(code) => out.push(status(code)),
                    TaskAnswer::Tasks(list) => {
                        out.extend(list.answer(q.request_id).into_iter().map(Downstream::QueryResponse))
                    }
                    TaskAnswer::Hold => {}
                }
            }
            Upstream::TargetSet(t) => {
                let side = t.side.map_or("-", |s| if s == Side::Buy { "buy" } else { "sell" });
                let with_note = if t.note.is_empty() {
                    String::new()
                } else {
                    format!(" note={}", t.note)
                };
                note(format!(
                    "target {} {} {side} {} base_rev={}{with_note}",
                    t.action.as_str(),
                    t.symbol,
                    t.amount_minor,
                    t.base_rev
                ));
                let mut s = server.lock().unwrap();
                let answer = |status: u16, body| {
                    Downstream::QueryResponse(QueryResponse {
                        request_id: t.request_id,
                        is_last: true,
                        status,
                        body,
                    })
                };
                match s.target_answer.clone() {
                    TargetAnswer::Apply => {
                        let before = s
                            .targets
                            .iter()
                            .find(|r| r.symbol == t.symbol)
                            .cloned()
                            .unwrap_or_else(|| TargetSnapshot {
                                symbol: t.symbol.clone(),
                                side: None,
                                amount: Amount::ZERO,
                                rev: 0,
                                ..example_target()
                            });
                        let row = TargetSnapshot {
                            rev: t.base_rev + 1,
                            side: t.side,
                            amount: Amount(i128::from(t.amount_minor) * 100_000_000),
                            set_us: now_us() as i64,
                            prev_side: before.side,
                            prev_amount: before.amount,
                            note: t.note.clone(),
                            ..before
                        };
                        s.targets.retain(|r| r.symbol != t.symbol);
                        s.targets.push(row.clone());
                        out.push(answer(0, QueryBody::Targets(vec![row])));
                    }
                    TargetAnswer::Conflict(row) => out.push(answer(
                        RejectCode::TargetConflict.as_u16(),
                        QueryBody::Targets(vec![row]),
                    )),
                    TargetAnswer::Status(code) => out.push(answer(code, QueryBody::Empty)),
                    TargetAnswer::Reject(code) => {
                        let code = RejectCode::from_u16(code).unwrap();
                        out.push(Downstream::Reject(Reject::new(
                            code,
                            MsgType::TargetSet,
                            t.request_id,
                            "refused",
                        )));
                    }
                    TargetAnswer::Unknown => out.push(Downstream::Reject(Reject::new(
                        RejectCode::UnsupportedMessage,
                        MsgType::TargetSet,
                        0,
                        "unknown message type",
                    ))),
                    TargetAnswer::Hold => {}
                }
            }
            Upstream::Query(q) if matches!(q.kind, QueryKind::RepliesSinceSeq(_)) => {
                let QueryKind::RepliesSinceSeq(since) = q.kind else {
                    unreachable!()
                };
                note(format!("query replies {since}"));
                let items: Vec<ReplyRecord> = server
                    .lock()
                    .unwrap()
                    .replies
                    .iter()
                    .filter(|r| r.reply_seq > since)
                    .cloned()
                    .collect();
                out.push(Downstream::QueryResponse(QueryResponse {
                    request_id: q.request_id,
                    is_last: true,
                    status: 0,
                    body: QueryBody::Replies(items),
                }));
            }
            Upstream::Query(q) => {
                // The backfill after a reconnect: no reports were missed.
                out.push(Downstream::QueryResponse(QueryResponse {
                    request_id: q.request_id,
                    is_last: true,
                    status: 0,
                    body: QueryBody::Empty,
                }));
            }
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
                // Symbols beyond the connection's limit are refused; the others get their value.
                let limit = server.lock().unwrap().sub_limit;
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
                out.push(Downstream::SubscribeResponse(SubscribeResponse {
                    request_id: m.request_id,
                    status: 0,
                    active: active.iter().cloned().collect(),
                    rejected,
                }));
                for item in &accepted {
                    out.push(md_value(&item.symbol, &md_bar(15, 171_200, false)));
                }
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
                    rejected: vec![],
                }));
            }
            Upstream::BarsRequest(b) if unavailable.load(Ordering::SeqCst) => {
                let day = kunlun_client::format_market_time(Market::CnA, b.to_us);
                note(format!("bars {} {}", b.symbol, &day[..10]));
                let result = BarsResult::Unavailable as u8;
                out.push(Downstream::BarsResponse(BarsResponse {
                    request_id: b.request_id,
                    result,
                    bars: vec![],
                    next_cursor_us: b.cursor_us,
                    has_more: false,
                }));
            }
            Upstream::BarsRequest(b) => {
                let day = kunlun_client::format_market_time(Market::CnA, b.to_us);
                note(format!("bars {} {}", b.symbol, &day[..10]));
                server
                    .lock()
                    .unwrap()
                    .bar_ranges
                    .push((b.symbol.clone(), b.from_us, b.to_us));
                let bars: Vec<BarItem> = fake_bars(b.to_us, b.include_forming, history.load(Ordering::SeqCst))
                    .into_iter()
                    .filter(|x| {
                        x.bar_end_us - 5 * MINUTE >= b.from_us && x.bar_end_us <= b.to_us && x.bar_end_us > b.cursor_us
                    })
                    .collect();
                let next_cursor_us = bars.last().map_or(b.cursor_us, |x| x.bar_end_us);
                out.push(Downstream::BarsResponse(BarsResponse {
                    request_id: b.request_id,
                    result: 0,
                    bars,
                    next_cursor_us,
                    has_more: false,
                }));
                // Values pushed after the page: the 09:45 bar completes, the 09:50 bar forms.
                if active.iter().any(|i| i.symbol == b.symbol) {
                    out.push(md_value(&b.symbol, &md_bar(15, 171_300, true)));
                    out.push(md_value(&b.symbol, &md_bar(20, 171_400, false)));
                }
            }
            Upstream::FillsRequest(r) => {
                note(format!("fills {} {} {}", r.symbol, r.from_us, r.to_us));
                let items: Vec<FillItem> = server
                    .lock()
                    .unwrap()
                    .fills
                    .iter()
                    .filter(|(sym, f)| *sym == r.symbol && (r.from_us..r.to_us).contains(&f.transact_us))
                    .map(|(_, f)| f.clone())
                    .collect();
                out.push(Downstream::FillsResponse(FillsResponse {
                    request_id: r.request_id,
                    result: 0,
                    market: 2,
                    symbol: r.symbol.clone(),
                    items,
                    next_cursor: String::new(),
                    has_more: false,
                }));
            }
            Upstream::InstrumentsRequest(r) => {
                note(format!(
                    "instruments day={} rev={} cursor={} limit={}",
                    r.trading_day, r.rev, r.cursor, r.limit
                ));
                match server.lock().unwrap().instruments.clone() {
                    InstrumentsAnswer::NotServed => {
                        out.push(Downstream::Reject(Reject::new(
                            RejectCode::UnsupportedMessage,
                            MsgType::InstrumentsRequest,
                            r.request_id,
                            "unsupported message type",
                        )));
                    }
                    InstrumentsAnswer::Master(m) => out.push(Downstream::InstrumentsResponse(m.page(&r))),
                }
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

/// An account-wide status (`client_ref` 0) of an order of the off-hours queue.
fn queue_status(order_id: u64, ord_status: OrdStatus, reject_code: u16, text: &str) -> OrderStatus {
    let cl = if order_id == QUEUED_ORDER_ID {
        QUEUED_CL
    } else {
        "Nrcrr9idbTq2"
    };
    OrderStatus {
        full_account: ACCOUNT.parse().unwrap(),
        order_id,
        client_order_id: cl.into(),
        client_ref: 0,
        ord_status,
        reject_code,
        ts_us: 2,
        text: text.into(),
    }
}

/// `client_ref` of the last successful send shown in `feedback`.
fn sent_ref(feedback: &Option<Feedback>) -> u32 {
    match feedback {
        Some(Feedback::Sent { client_ref, .. }) => *client_ref,
        Some(Feedback::Failed(e)) => panic!("not sent: {e}"),
        None => panic!("nothing sent"),
    }
}

/// `cfg` without the bar cache. The fake serves a range's last day as the current day and numbers
/// the closes of the days before it from the range's start, so bars it gives for one day differ
/// from range to range, which a real bar store's never do; the tests of the chart's loads therefore
/// read every window whole, and the cache has a test of its own.
fn uncached(cfg: AppConfig) -> AppConfig {
    AppConfig {
        bar_cache_symbols: 0,
        ..cfg
    }
}

fn wait_until(app: &mut TradingApp, what: &str, done: impl Fn(&TradingApp) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        app.poll_login();
        app.poll_chart();
        app.poll_instruments();
        app.poll_fills();
        app.drain_events();
        if done(app) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn logs_in_trades_and_logs_out_through_the_bridge() {
    let gw = start_gateway();
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();

    let ctx = egui::Context::default();
    let cfg =
        AppConfig::for_test(|_| None, dir.path()).with_connection(ConnectionConfig::for_test(&gw.addr, &ca_file, &[]));
    let mut app = TradingApp::new(&ctx, uncached(cfg), Default::default(), None);
    app.login.account = ACCOUNT.into();

    // A wrong password ends in a login error carrying the reject code.
    app.login.password = "wrong".into();
    app.start_login();
    assert!(app.login.password.is_empty(), "the password is not kept in the form");
    wait_until(&mut app, "the rejected login", |a| {
        matches!(a.conn, Conn::Idle) && a.login.error.is_some()
    });
    assert!(
        matches!(app.login.error, Some(ClientError::LoginRejected { code: 2200, .. })),
        "{:?}",
        app.login.error
    );

    // The right password logs in and loads the day's orders (two query parts).
    app.login.password = PASSWORD.into();
    app.start_login();
    wait_until(&mut app, "the order snapshot", |a| {
        a.orders.find_by_client_order_id(SNAPSHOT_CL).is_some()
    });
    // The A-share snapshot order of 200 shares is listed as 2 lots.
    let snap = app.orders.find(SNAPSHOT_ORDER_ID).unwrap();
    let shown = |r: &crate::model::orders::OrderRow, q: u64| qty_text(is_cna(r.market, &r.symbol), q);
    assert_eq!(
        (
            shown(snap, snap.qty),
            shown(snap, snap.leaves_qty),
            shown(snap, snap.cum_qty)
        ),
        ("2".to_string(), "2".to_string(), "0".to_string())
    );
    let session = app.session().unwrap();
    assert_eq!(session.session_id(), Some(SESSION_ID));
    assert_eq!(
        session.trust,
        kunlun_client::TrustAnchor::CaPemFile(ca_file.clone()),
        "verified with the CA certificate of the settings"
    );
    assert!(app.login.error.is_none());

    // The order is pending under its client_ref; the 150=0 report arrives before the order
    // status, and the two end up as one row, numbered, with the server's ClOrdID, and New.
    let req = NewOrderRequest::limit(Market::Fx, "EURUSD", Side::Buy, Price::new(108_345, 5).unwrap(), 1_000);
    app.send_order(req);
    let first = sent_ref(&app.order_feedback);
    assert_eq!(
        app.orders.find_by_client_ref(first).unwrap().status,
        OrdStatus::PendingNew
    );
    wait_until(&mut app, "the new order", |a| {
        a.orders
            .find_by_client_ref(first)
            .is_some_and(|r| r.order_id == Some(ORDER_ID))
    });
    let row = app.orders.find(ORDER_ID).unwrap();
    assert_eq!(
        (row.client_ref, row.client_order_id.as_str(), row.status, row.qty),
        (Some(first), ORDER_CL, OrdStatus::New, 1_000)
    );
    assert_eq!(shown(row, row.qty), "1000", "FX quantities stay in units");
    assert!(
        app.order_feedback.is_none(),
        "the order status answers the order, so \"sent\" is gone"
    );
    assert_eq!(app.orders.len(), 2);
    assert_eq!(app.reports.page(&Default::default(), 0).matching, 1);

    // A rejected order is marked rejected and listed as a notice linked by its client_ref.
    let req = NewOrderRequest::market_order(Market::Fx, "EURUSD", Side::Sell, REJECTED_QTY);
    app.send_order(req);
    let second = sent_ref(&app.order_feedback);
    assert_ne!(first, second);
    wait_until(&mut app, "the reject", |a| a.notices.unread() > 0);
    let notice = app.notices.newest_first().next().unwrap();
    assert!(matches!(notice.kind, NoticeKind::Reject { code: 6001, .. }));
    assert_eq!(
        (notice.client_ref, notice.order_id, notice.client_order_id.as_deref()),
        (Some(second), None, None)
    );
    let order = notice.order.as_ref().map(|o| order_summary::text(Lang::En, o));
    assert_eq!(
        order.as_deref(),
        Some("Sell EURUSD 13 EUR"),
        "the request sent names the order"
    );
    assert_eq!(
        app.orders.find_by_client_ref(second).unwrap().status,
        OrdStatus::Rejected
    );
    assert!(app.order_feedback.is_none(), "a reject answers the order too");

    // A rejected replace is attributed to the order it targeted through its client_ref.
    app.send_replace(SNAPSHOT_ORDER_ID, ReplaceChange::Qty(100));
    let replace = sent_ref(&app.replace_feedback);
    wait_until(&mut app, "the replace reject", |a| a.notices.unread() > 1);
    let notice = app.notices.newest_first().next().unwrap();
    assert!(matches!(notice.kind, NoticeKind::Reject { code: 5008, .. }));
    assert_eq!(
        (notice.client_ref, notice.order_id, notice.client_order_id.as_deref()),
        (Some(replace), Some(SNAPSHOT_ORDER_ID), Some(SNAPSHOT_CL))
    );
    let order = notice.order.as_ref().map(|o| order_summary::text(Lang::ZhCn, o));
    assert_eq!(
        order.as_deref(),
        Some("卖出 600519 2 @ 1688.00 CNY"),
        "the order list's row names the order"
    );
    let row = app.orders.find(SNAPSHOT_ORDER_ID).unwrap();
    assert_eq!(
        (row.status, row.last_reject.as_ref().and_then(|r| r.code)),
        (OrdStatus::New, Some(5008))
    );
    assert!(app.replace_feedback.is_none());

    // Cancelling closes the order; the report is matched by order_id (tag 37).
    app.send_cancel(ORDER_ID);
    sent_ref(&app.cancel_feedback);
    wait_until(&mut app, "the cancel", |a| {
        a.orders.find(ORDER_ID).is_some_and(|r| r.status == OrdStatus::Canceled)
    });
    assert!(
        app.cancel_feedback.is_none(),
        "the 150=4 report about the order answers the cancel"
    );
    assert_eq!(app.reports.page(&Default::default(), 0).matching, 2);

    // Copy all: the table as CSV in the interface language, newest first, the code and the
    // server text at the end; each notice names its order as it was when the notice came.
    let (zh, rows) = notices_csv(texts(Lang::ZhCn), Lang::ZhCn, &app.cfg.tz, &app.notices);
    let lines: Vec<&str> = zh.split("\r\n").collect();
    assert_eq!((rows, lines.len()), (2, 4), "{zh}");
    assert_eq!(lines[0], "时间,消息,委托编号,委托信息,代码,服务器原文");
    let replace_row = format!(",请求被拒绝 / 改单：[5008] {},{SNAPSHOT_CL},卖出 600519 2 @ 1688.00 CNY,5008 replace_not_supported,replace not supported", describe_reject_code(5008, Lang::ZhCn));
    assert!(lines[1].ends_with(&replace_row), "{}", lines[1]);
    let order_row = format!(
        ",请求被拒绝 / 新委托：[6001] {},,卖出 EURUSD 13 EUR,6001 rate_limited,rate limited",
        describe_reject_code(6001, Lang::ZhCn)
    );
    assert!(lines[2].ends_with(&order_row), "{}", lines[2]);
    let (en, _) = notices_csv(texts(Lang::En), Lang::En, &app.cfg.tz, &app.notices);
    assert!(
        en.starts_with("Time,Message,Order ID,Order,Code,Server text\r\n"),
        "{en}"
    );
    assert!(
        en.contains(&format!(
            "Request rejected / Replace: [5008] {},{SNAPSHOT_CL},Sell 600519 2 @ 1688.00 CNY,",
            describe_reject_code(5008, Lang::En)
        )),
        "{en}"
    );

    // Every panel draws with real data in both languages, with the detail window open.
    app.report_detail = app.reports.page(&Default::default(), 0).rows.first().map(|r| r.id);
    app.select_order(SNAPSHOT_CL);
    assert_eq!(
        app.cancel_form.target_client_order_id(),
        Ok(SNAPSHOT_CL),
        "selecting an order fills both panels"
    );
    let cl = app.replace_form.target_client_order_id().unwrap();
    assert_eq!(
        app.orders.find_by_client_order_id(cl).and_then(|r| r.order_id),
        Some(SNAPSHOT_ORDER_ID),
        "the panel's ClOrdID resolves to the order_id"
    );
    for lang in [Lang::En, Lang::ZhCn] {
        for tab in [
            Tab::Orders,
            Tab::Positions,
            Tab::Plan,
            Tab::Reports,
            Tab::Notices,
            Tab::Log,
        ] {
            app.lang = lang;
            app.tab = tab;
            let out = ctx.run(egui::RawInput::default(), |ctx| app.frame(ctx));
            assert!(!out.shapes.is_empty());
        }
    }
    assert_eq!(app.notices.unread(), 0, "showing the notifications tab marks them read");
    // The frames asked for positions, targets, cash and the account's PnL; the fake has none.
    wait_until(&mut app, "the positions tab's answers", |a| !a.refresh.loading());
    for q in ["query positions", "query targets", "query cash", "query pnl"] {
        assert_eq!(gw.count(q), 1, "{q}");
    }

    // Logging out returns every view to its state before the login; the login form keeps
    // its account.
    app.order_form.symbol = "EURUSD".into();
    app.report_filter.text = "EUR".into();
    app.report_page = 1;
    app.tab = Tab::Reports;
    app.logout();
    assert!(matches!(app.conn, Conn::Idle));
    assert_eq!(
        (
            app.orders.len(),
            app.notices.newest_first().count(),
            app.reports.page(&Default::default(), 0).matching
        ),
        (0, 0, 0)
    );
    assert_eq!(app.order_form, OrderForm::default());
    assert_eq!(
        (&app.replace_form, &app.cancel_form),
        (&ReplaceForm::default(), &CancelForm::default())
    );
    assert!(app.order_feedback.is_none() && app.replace_feedback.is_none() && app.cancel_feedback.is_none());
    assert_eq!(app.report_filter, ReportFilter::default());
    assert_eq!(
        (app.report_page, app.report_detail, app.orders_query, app.tab),
        (0, None, None, Tab::Orders)
    );
    assert_eq!(
        (
            &app.positions,
            app.refresh.loading(),
            app.refresh.next_wake(now_us()),
            app.orders_query_sent_us
        ),
        (&PositionsState::default(), false, None, None)
    );
    assert_eq!((app.last_disconnect_us, app.subs.sent().len()), (0, 0));
    assert_eq!(app.login.account.as_str(), ACCOUNT);
    let out = ctx.run(egui::RawInput::default(), |ctx| app.frame(ctx));
    assert!(!out.shapes.is_empty());
    assert!(
        gw.market_requests().is_empty(),
        "no A-share symbol was typed, so nothing was subscribed"
    );
}

/// Logs `app` in at `gw`, verified with `ca_file`, and waits for the day's orders. The connection
/// settings name `gw` and `ca_file` and keep their backup ports.
fn log_in(app: &mut TradingApp, gw: &FakeGateway, ca_file: &std::path::Path) {
    log_in_as(app, gw, ca_file, ACCOUNT);
}

/// [`log_in`] with `account`; the fake takes any account with the password.
fn log_in_as(app: &mut TradingApp, gw: &FakeGateway, ca_file: &std::path::Path, account: &str) {
    let backup_ports = app.cfg.connection.backup_ports.clone();
    app.cfg.connection = ConnectionConfig::for_test(&gw.addr, ca_file, &backup_ports);
    app.login.account = account.into();
    app.login.password = PASSWORD.into();
    app.start_login();
    wait_until(app, "the order snapshot", |a| {
        a.orders.find_by_client_order_id(SNAPSHOT_CL).is_some()
    });
}

/// A loopback port nothing listens on (bound, then released).
fn closed_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// The port of `host:port`.
fn port(addr: &str) -> u16 {
    addr.rsplit_once(':').unwrap().1.parse().unwrap()
}

#[test]
fn a_login_whose_address_cannot_be_connected_to_goes_through_a_backup_port() {
    use crate::bridge::Session;
    use kunlun_client::update::Endpoint;
    use kunlun_client::{ConnState, TargetInfo, TrustAnchor};

    let gw = start_gateway();
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    let (closed, backup) = (closed_port(), port(&gw.addr));
    let ctx = egui::Context::default();
    let primary = format!("127.0.0.1:{closed}");
    let cfg = AppConfig::for_test(|_| None, dir.path()).with_connection(ConnectionConfig::for_test(
        &primary,
        &ca_file,
        &[backup],
    ));
    assert_eq!(cfg.connection.backup_ports, [backup]);
    let mut app = TradingApp::new(&ctx, uncached(cfg), Default::default(), None);
    app.login.account = ACCOUNT.into();
    app.login.password = PASSWORD.into();
    let trust = TrustAnchor::CaPemFile(ca_file.clone());

    // Logged out, updates go to the settings' address, then to their backup ports.
    assert_eq!(
        app.update_endpoint(),
        Some(Endpoint::Gateway {
            addr: primary.clone(),
            trust: trust.clone(),
            backup_ports: vec![backup]
        })
    );

    // Nothing listens on the settings' address: the login goes through the backup port.
    app.start_login();
    wait_until(&mut app, "the order snapshot", |a| {
        a.orders.find_by_client_order_id(SNAPSHOT_CL).is_some()
    });
    assert!(app.login.error.is_none());
    let session = app.session().unwrap();
    assert_eq!(session.addr, primary, "the session keeps the login's address");
    assert_eq!(session.backup_ports, [backup]);
    assert_eq!(
        session.target(),
        Some(TargetInfo {
            index: 1,
            addr: gw.addr.clone()
        })
    );
    assert_eq!(
        app.cache_server.as_deref(),
        Some(primary.as_str()),
        "the market data belongs to the login's address"
    );

    // Logged in, updates go first to the address logged in to, then to the login's address.
    let reached = Endpoint::Gateway {
        addr: gw.addr.clone(),
        trust: trust.clone(),
        backup_ports: vec![closed],
    };
    assert_eq!(app.update_endpoint(), Some(reached.clone()));

    // A lost connection reconnects from the backup port; while reconnecting updates still go there
    // first.
    gw.drop_connections();
    wait_until(&mut app, "the disconnect", |a| {
        a.notices
            .newest_first()
            .any(|n| matches!(n.kind, NoticeKind::Disconnected(_)))
    });
    wait_until(&mut app, "the login again", |a| {
        assert_eq!(
            a.update_endpoint().map(|e| e.addr().to_string()),
            Some(gw.addr.clone()),
            "{:?}",
            a.session().map(Session::state)
        );
        a.session().is_some_and(|s| s.state() == ConnState::LoggedIn) && gw.count("end") >= 1
    });
    assert_eq!(
        app.session().and_then(Session::target),
        Some(TargetInfo {
            index: 1,
            addr: gw.addr.clone()
        })
    );
    assert_eq!(app.update_endpoint(), Some(reached));

    // Logged out again: the settings' address first.
    app.logout();
    assert_eq!(
        app.update_endpoint(),
        Some(Endpoint::Gateway {
            addr: primary,
            trust,
            backup_ports: vec![backup]
        })
    );
}

/// The texts the last of three frames of `app` drew (the login block shows from its second frame).
fn frame_texts(ctx: &egui::Context, app: &mut TradingApp) -> Vec<String> {
    crate::update::tests::texts(ctx, app)
}

/// A logged-out window with the account and password filled in, to `addr` verified with the CA
/// certificate `ca` and trying `backup_ports`, its log file `log`, in Chinese.
fn login_app(
    ctx: &egui::Context,
    dir: &std::path::Path,
    addr: &str,
    ca: &std::path::Path,
    backup_ports: &[u16],
    log: Option<std::path::PathBuf>,
) -> TradingApp {
    let cfg = AppConfig::for_test(|_| None, dir).with_connection(ConnectionConfig::for_test(addr, ca, backup_ports));
    let mut app = TradingApp::new(ctx, uncached(cfg), Default::default(), log);
    app.lang = Lang::ZhCn;
    app.login.account = ACCOUNT.into();
    app.login.password = PASSWORD.into();
    app
}

#[test]
fn a_missing_ca_stops_the_login_and_one_put_in_place_is_used_by_the_next_login() {
    let gw = start_gateway();
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("certs").join("ca.pem");
    let log = dir.path().join("logs").join("kunlun-trading-app-1.log");
    let ctx = egui::Context::default();
    let mut app = login_app(&ctx, dir.path(), &gw.addr, &ca_file, &[], Some(log.clone()));
    assert_eq!(app.cfg.connection.ca, CaCheck::Missing, "checked at start");

    // The card names the missing file without the log file; the button stays usable.
    let shown = frame_texts(&ctx, &mut app);
    let missing = "无法登录：目录下找不到连接服务器所需的证书文件 (ca.pem)".to_string();
    assert!(shown.contains(&missing), "{shown:?}");
    assert!(!shown.iter().any(|t| t.starts_with("日志：")), "{shown:?}");
    assert!(crate::ui::login::ready(&app, now_us()));

    // A login checks again, still finds nothing and connects nowhere; the password stays typed.
    app.start_login();
    assert!(matches!(app.conn, Conn::Idle) && app.login.error.is_none());
    assert_eq!(
        (&app.cfg.connection.ca, app.login.password.as_str()),
        (&CaCheck::Missing, PASSWORD)
    );
    assert!(frame_texts(&ctx, &mut app).contains(&missing));
    assert!(gw.seen().is_empty(), "{:?}", gw.seen());

    // Put in place while the App runs, the next login uses it.
    std::fs::create_dir_all(ca_file.parent().unwrap()).unwrap();
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    app.start_login();
    wait_until(&mut app, "the login with the certificate in place", |a| {
        a.session().and_then(|s| s.session_id()) == Some(SESSION_ID)
    });
    assert!(matches!(&app.cfg.connection.ca, CaCheck::Usable { path, .. } if *path == ca_file));
    assert!(app.login.error.is_none());
}

#[test]
fn a_ca_file_that_cannot_be_used_stops_the_login() {
    let gw = start_gateway();
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    // The gateway's own certificate in place of the CA's: not a CA certificate.
    let server = issue_server_cert(
        &generate_ca("kunlun-trading-app test CA", 2).unwrap(),
        &["localhost".into()],
        1,
    )
    .unwrap();
    std::fs::write(&ca_file, &server.cert_pem).unwrap();
    let ctx = egui::Context::default();
    let mut app = login_app(&ctx, dir.path(), &gw.addr, &ca_file, &[], None);
    app.start_login();
    assert!(matches!(app.conn, Conn::Idle));
    assert!(
        matches!(
            &app.cfg.connection.ca,
            CaCheck::Unusable {
                fault: crate::config::CaFault::NotCa { .. },
                ..
            }
        ),
        "{:?}",
        app.cfg.connection.ca
    );
    let shown = frame_texts(&ctx, &mut app);
    let prefix = format!("CA 证书文件无法使用（{}）：", ca_file.display());
    assert!(
        shown
            .iter()
            .any(|t| t.starts_with(&prefix) && t.ends_with(" 不是 CA 证书。请联系管理员。")),
        "{shown:?}"
    );
    assert!(shown.contains(&"日志：未写入".to_string()), "{shown:?}");
    assert!(
        !shown.contains(&"打开日志目录".to_string()),
        "no log file, no link: {shown:?}"
    );
}

#[test]
fn connection_settings_that_cannot_be_used_disable_the_login() {
    let gw = start_gateway();
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    let file = dir.path().join("connection.env");
    let ctx = egui::Context::default();
    let mut app = login_app(&ctx, dir.path(), "gw.example.com", &ca_file, &[], None);
    app.cfg.connection.problem = Some(ConnProblem {
        file: Some(file.clone()),
        what: "KUNLUN_GATEWAY_ADDR".into(),
    });
    assert!(!crate::ui::login::ready(&app, now_us()), "the button is disabled");
    let shown = frame_texts(&ctx, &mut app);
    assert!(
        shown.contains(&format!(
            "连接设置无效（{}：KUNLUN_GATEWAY_ADDR）。请联系管理员重新安装。",
            file.display()
        )),
        "{shown:?}"
    );
    assert!(
        !shown.iter().any(|t| t.starts_with("无法登录：")),
        "the CA certificate is not named while the settings cannot be used: {shown:?}"
    );
    // Even asked directly, nothing connects, and updates have nowhere to go.
    app.start_login();
    assert!(matches!(app.conn, Conn::Idle) && app.login.error.is_none());
    assert_eq!(app.update_endpoint(), None);
}

#[test]
fn a_certificate_failure_pauses_the_login_with_a_countdown() {
    let gw = start_gateway();
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    // A CA certificate, but not the gateway's.
    std::fs::write(&ca_file, generate_ca("another CA", 2).unwrap().cert_pem).unwrap();
    let log = dir.path().join("logs").join("a.log");
    let ctx = egui::Context::default();
    let mut app = login_app(&ctx, dir.path(), &gw.addr, &ca_file, &[], Some(log.clone()));
    let before = now_us();
    app.start_login();
    wait_until(&mut app, "the failed login", |a| {
        matches!(a.conn, Conn::Idle) && a.login.error.is_some()
    });
    assert!(
        matches!(app.login.error, Some(ClientError::Tls(_))),
        "{:?}",
        app.login.error
    );
    let until = app.login.cooldown_until_us;
    assert!(
        until >= before + TLS_COOLDOWN_US && until <= now_us() + TLS_COOLDOWN_US,
        "a pause of 20 s"
    );
    assert!(!crate::ui::login::ready(&app, now_us()));

    // The card explains it, names the log file, and the button counts down.
    let shown = frame_texts(&ctx, &mut app);
    assert!(
        shown.contains(&"无法验证服务器证书：CA 证书与服务器不符，或服务器证书已过期。请联系管理员。".to_string()),
        "{shown:?}"
    );
    assert!(shown.contains(&format!("日志：{}", log.display())), "{shown:?}");
    assert!(
        shown.contains(&"打开日志目录".to_string()),
        "the link that shows the log file: {shown:?}"
    );
    assert!(
        shown
            .iter()
            .any(|t| t.starts_with("登录（") && t.ends_with(" 秒后可重试）")),
        "{shown:?}"
    );
    assert_eq!(
        (
            app.cooldown_left_s(until - TLS_COOLDOWN_US),
            app.cooldown_left_s(until - 1),
            app.cooldown_left_s(until)
        ),
        (Some(20), Some(1), None)
    );

    // During the pause a login does nothing.
    app.login.password = PASSWORD.into();
    app.start_login();
    assert!(matches!(app.conn, Conn::Idle) && matches!(app.login.error, Some(ClientError::Tls(_))));
    assert_eq!(app.login.password, PASSWORD, "kept for the next try");

    // A server out of reach starts no pause; neither does a rejected login.
    app.login.cooldown_until_us = 0;
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    app.login.password = "wrong".into();
    app.start_login();
    wait_until(&mut app, "the rejected login", |a| {
        matches!(a.conn, Conn::Idle) && a.login.error.is_some()
    });
    assert!(matches!(app.login.error, Some(ClientError::LoginRejected { .. })) && app.login.cooldown_until_us == 0);

    // With the gateway's CA certificate the login goes through.
    app.login.password = PASSWORD.into();
    assert!(crate::ui::login::ready(&app, now_us()));
    app.start_login();
    wait_until(&mut app, "the login", |a| {
        a.session().and_then(|s| s.session_id()) == Some(SESSION_ID)
    });
}

#[test]
fn a_server_out_of_reach_is_named_with_its_backup_ports() {
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, generate_ca("kunlun-trading-app test CA", 2).unwrap().cert_pem).unwrap();
    let primary = closed_port();
    let backup = std::iter::repeat_with(closed_port).find(|p| *p != primary).unwrap();
    let ctx = egui::Context::default();
    let addr = format!("127.0.0.1:{primary}");
    let mut app = login_app(&ctx, dir.path(), &addr, &ca_file, &[backup], None);
    app.start_login();
    wait_until(&mut app, "the failed login", |a| {
        matches!(a.conn, Conn::Idle) && a.login.error.is_some()
    });
    assert!(
        matches!(app.login.error, Some(ClientError::Io(_) | ClientError::Timeout(_))),
        "{:?}",
        app.login.error
    );
    assert_eq!(app.login.cooldown_until_us, 0, "no pause");
    let shown = frame_texts(&ctx, &mut app);
    let far = format!(
        "无法连接服务器 {addr}（含备用端口 {backup}）。请检查网络（例如 VPN 等网络）后再试；持续发生请联系管理员。"
    );
    assert!(shown.contains(&far), "{shown:?}");
}

/// `(minutes after 09:30, close mantissa, complete)` of every chart bar of the market-data day.
fn chart_bars(app: &TradingApp) -> Vec<(i64, i64, bool)> {
    app.chart
        .bars
        .iter()
        .filter(|b| b.bar_end_us > MD_OPEN)
        .map(|b| ((b.bar_end_us - MD_OPEN) / MINUTE, b.close.mantissa, b.is_final))
        .collect()
}

/// The chart of `symbol` shows the fake's last seven days after two warm-up days, and on the
/// market-data day three loaded bars, the 09:45 bar completed by a pushed value and the forming
/// 09:50 bar.
fn chart_complete(app: &TradingApp, symbol: &str) -> bool {
    app.chart.symbol.as_deref() == Some(symbol)
        && app.chart.day == MD_DAY
        && matches!(app.chart.load, ChartLoad::Ready)
        && chart_bars(app)
            == vec![
                (5, 170_500, true),
                (10, 170_800, true),
                (15, 171_300, true),
                (20, 171_400, false),
            ]
        && app.chart.shown_days() == MD_SHOWN
        && app.chart.first_shown() == 2 * HISTORY_ENDS.len()
        && app.chart.bars.len() == (MD_SHOWN.len() + 1) * HISTORY_ENDS.len() + 4
}

#[test]
fn the_charts_fills_reach_back_as_far_as_its_bars_from_the_fill_history() {
    let gw = start_gateway();
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    // The history: a buy three weekdays before the market-data day, a sell on it, one of another
    // symbol, and one before the chart's first loaded day.
    let fill = |id: &str, side: Side, price: i64, at_us: i64| FillItem {
        exec_id: id.into(),
        order_id: 7,
        side,
        trade_class: 0,
        qty: 200,
        price: px(price),
        transact_us: at_us,
    };
    let day = 24 * 60 * MINUTE;
    let earlier = fill(
        "F20261029000000001",
        Side::Buy,
        169_000,
        MD_OPEN - 4 * day + 32 * MINUTE,
    );
    let today = fill("F20261102000000002", Side::Sell, 170_600, MD_OPEN + 7 * MINUTE);
    let other = fill("F20261102000000003", Side::Buy, 1_100, MD_OPEN + 8 * MINUTE);
    let too_old = fill("F20261001000000004", Side::Buy, 150_000, MD_OPEN - 40 * day);
    gw.set(|s| {
        s.fills = vec![
            ("600519".into(), earlier),
            ("600519".into(), today.clone()),
            ("000001".into(), other),
            ("600519".into(), too_old),
        ]
    });
    let ctx = egui::Context::default();
    let mut app = TradingApp::new(
        &ctx,
        uncached(AppConfig::for_test(|_| None, dir.path())),
        Default::default(),
        None,
    );
    assert_eq!(app.sync_fills(now_us()), None, "nothing before the login");
    log_in(&mut app, &gw, &ca_file);
    assert_eq!(app.sync_fills(now_us()), None, "nothing before the chart has bars");
    assert!(app.fills_load.is_none());

    app.order_form.symbol = "600519".into();
    let t0 = now_us();
    let _ = app.sync_market(t0);
    let _ = app.sync_market(t0 + DEBOUNCE_US);
    wait_until(&mut app, "the chart of 600519", |a| chart_complete(a, "600519"));

    // One reading from midnight of the first loaded day (a warm-up day) to a minute after now.
    let now = now_us();
    let _ = app.sync_fills(now);
    let from = history_start(app.chart.bars[0].bar_end_us);
    wait_until(&mut app, "the history", |a| {
        a.fills.len() == 2 && a.fills_load.is_none()
    });
    let asked: Vec<String> = gw.seen().into_iter().filter(|s| s.starts_with("fills ")).collect();
    assert_eq!(asked.len(), 1, "{asked:?}");
    let parts: Vec<&str> = asked[0].split(' ').collect();
    assert_eq!((parts[1], parts[2].parse::<i64>().unwrap()), ("600519", from));
    let to: i64 = parts[3].parse().unwrap();
    assert!(
        (now as i64 + HISTORY_AHEAD_US..=now_us() as i64 + HISTORY_AHEAD_US).contains(&to),
        "{to}"
    );
    let marks: Vec<_> = app
        .fills
        .of("600519")
        .iter()
        .map(|m| (m.side, m.price, m.qty, m.bar_end_us))
        .collect();
    assert_eq!(
        marks,
        [
            (Side::Buy, px(169_000), 200, MD_OPEN - 4 * day + 35 * MINUTE),
            (Side::Sell, px(170_600), 200, MD_OPEN + 10 * MINUTE)
        ]
    );

    // Covered: no second reading; the same fill from the reports is no second mark.
    assert_eq!(app.sync_fills(now_us()), None);
    assert!(app.fills_load.is_none());
    let mut er = fix_report(
        ORDER_ID,
        ORDER_CL,
        None,
        ExecType::Trade,
        OrdStatus::PartiallyFilled,
        900,
    );
    er.exec_id = today.exec_id.clone();
    (er.market, er.exchange, er.symbol, er.side) = (
        Market::CnA,
        Some(kunlun_common::market::Exchange::Sse),
        "600519".into(),
        Side::Sell,
    );
    (er.last_qty, er.last_px, er.cum_qty, er.leaves_qty, er.transact_time_us) =
        (200, Some(px(170_600)), 200, 800, today.transact_us);
    let fix = Bytes::from(encode_exec_report(
        &er,
        &Header::for_market(Market::CnA, "KUNLUN-ORD", 900, false, er.transact_time_us),
    ));
    gw.push(Downstream::ExecReport(ExecReport {
        reply_seq: 900,
        full_account: ACCOUNT.parse().unwrap(),
        fix,
    }));
    wait_until(&mut app, "the report", |a| {
        a.reports.page(&Default::default(), 0).matching >= 1
    });
    assert_eq!(app.fills.len(), 2);

    // Logging out forgets the history; the next login reads it again.
    app.logout();
    assert!(app.fills_load.is_none() && app.fills.len() == 0);
}

#[test]
fn the_price_and_the_chart_follow_the_order_form_symbol() {
    let gw = start_gateway();
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    let ctx = egui::Context::default();
    let mut app = TradingApp::new(
        &ctx,
        uncached(AppConfig::for_test(|_| None, dir.path())),
        Default::default(),
        None,
    );
    assert_eq!(app.sync_market(now_us()), None, "nothing is followed before the login");
    log_in(&mut app, &gw, &ca_file);

    // A code that is not a complete A-share symbol is not followed.
    let t0 = now_us();
    app.order_form.symbol = "6005".into();
    assert_eq!(app.sync_market(t0), None);

    // The symbol is subscribed only after it stayed unchanged for the debounce time.
    app.order_form.symbol = "600519".into();
    assert_eq!(app.sync_market(t0 + 10_000), Some(Duration::from_micros(DEBOUNCE_US)));
    assert_eq!(
        app.sync_market(t0 + 10_000 + DEBOUNCE_US - 1),
        Some(Duration::from_micros(1))
    );
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        gw.market_requests().is_empty(),
        "nothing sent before the symbol settled"
    );
    assert_eq!(app.sync_market(t0 + 10_000 + DEBOUNCE_US), None);
    assert_eq!(app.market.symbol(), Some("600519"));
    assert_eq!(app.chart.symbol.as_deref(), Some("600519"));

    // The chart moves to the value's trading day and shows its bars with the pushed values, and
    // the six weekdays before it after two warm-up days; the title names the days the plot reaches:
    // five days back from 12 bars after the newest bar reach into a sixth.
    wait_until(&mut app, "the chart of 600519", |a| chart_complete(a, "600519"));
    assert_eq!(
        (app.chart.days(), app.chart.warmup(), app.chart.viewport()),
        (7, 2, ChartViewport::reset(5.0))
    );
    assert_eq!((app.chart.exhausted(), app.chart.placeholder_days()), (None, 0));
    assert_eq!(app.chart.prev_close, Some(px(170_000)));
    assert!(gw.seen().contains(&format!("bars 600519 {}", day_text(MD_DAY))));
    assert_eq!(
        chart_title(texts(Lang::En), Lang::En, &app.chart, &app.instruments),
        "600519 2026/10/26 (Mon) ~ 2026/11/2 (Mon) · M5"
    );
    assert_eq!(
        days_loaded(texts(Lang::En), &app.chart),
        None,
        "every day asked for has bars"
    );

    // The latest value shows under the symbol and its price goes into the price field.
    let now = now_us();
    let PriceLine::Value(v) = app.market.view(Some("600519"), now) else {
        panic!("{:?}", app.market.view(Some("600519"), now))
    };
    assert_eq!((v.close, v.forming, v.stale, v.state), (px(171_400), true, false, None));
    assert_eq!(v.change.unwrap().text(), "+14.00 (+0.82%)");
    assert_eq!(v.time, bar_time_label(MD_OPEN + 20 * MINUTE, now));
    assert_eq!(
        app.market.view(Some("600000"), now),
        PriceLine::Hidden,
        "not under another symbol"
    );
    app.order_form.fill_price(v.close);
    assert_eq!(app.order_form.price, "1714.00");

    // Every panel draws the price line and the chart in both languages.
    for lang in [Lang::En, Lang::ZhCn] {
        app.lang = lang;
        let out = ctx.run(egui::RawInput::default(), |ctx| app.frame(ctx));
        assert!(!out.shapes.is_empty());
    }

    // Six days viewed are loaded already. Eight and then ten within the debounce time reach
    // beyond the seven loaded days: one load once the viewport settled, of the ten days and
    // their margin.
    let loads = gw.bar_loads("600519");
    let t = now_us();
    let debounce = Duration::from_micros(WINDOW_DEBOUNCE_US);
    let span = |app: &mut TradingApp, days: f64, at: u64| {
        let view = app.chart.viewport().set_span(days);
        app.chart.set_viewport(view, at);
    };
    span(&mut app, 6.0, t);
    assert_eq!(app.sync_chart(t), None, "six of the seven loaded days");
    for (k, days) in [8.0, 10.0].into_iter().enumerate() {
        let at = t + (k as u64 + 1) * 100_000;
        span(&mut app, days, at);
        assert_eq!(app.sync_chart(at), Some(debounce), "{days} days");
    }
    assert_eq!(
        app.sync_chart(t + 200_000 + WINDOW_DEBOUNCE_US - 1),
        Some(Duration::from_micros(1))
    );
    assert!(
        app.chart_load.is_none() && app.chart.days() == 7,
        "nothing loads before the viewport settled"
    );
    assert_eq!(app.sync_chart(t + 200_000 + WINDOW_DEBOUNCE_US), None);
    assert!(app.chart_load.is_some(), "the settled viewport loads");
    // Ten days back from 12 bars after the newest bar (09:45) reach eleven.
    assert_eq!((app.chart.days(), app.chart.warmup()), (window_days(11), 2));
    wait_until(&mut app, "fourteen days", |a| {
        matches!(a.chart.load, ChartLoad::Ready) && a.chart.shown_days().len() == 14
    });
    assert_eq!(
        (
            app.chart.first_shown(),
            app.chart.exhausted(),
            app.chart.placeholder_days()
        ),
        (2 * HISTORY_ENDS.len(), None, 0)
    );
    assert_eq!(days_loaded(texts(Lang::En), &app.chart), None);
    assert_eq!(
        chart_title(texts(Lang::En), Lang::En, &app.chart, &app.instruments),
        "600519 2026/10/19 (Mon) ~ 2026/11/2 (Mon) · M5"
    );
    for lang in [Lang::En, Lang::ZhCn] {
        app.lang = lang;
        let out = ctx.run(egui::RawInput::default(), |ctx| app.frame(ctx));
        assert!(!out.shapes.is_empty());
    }
    assert_eq!(gw.bar_loads("600519"), loads + 1, "one load for the two changes");
    // Five days again: nothing loads, the loaded days stay.
    span(&mut app, 5.0, now_us());
    assert_eq!(app.sync_chart(now_us() + WINDOW_DEBOUNCE_US), None);
    no_more_loads(&mut app, &gw, "600519", loads + 1);
    assert_eq!(app.chart.shown_days().len(), 14);
    assert_eq!(
        chart_title(texts(Lang::En), Lang::En, &app.chart, &app.instruments),
        "600519 2026/10/26 (Mon) ~ 2026/11/2 (Mon) · M5"
    );

    // Switching symbols unsubscribes the old one; a code typed over within the debounce time
    // is never subscribed.
    let t1 = now_us();
    app.order_form.symbol = "000001".into();
    assert!(app.sync_market(t1).is_some());
    app.order_form.symbol = "000002".into();
    assert_eq!(app.sync_market(t1 + 200_000), Some(Duration::from_micros(DEBOUNCE_US)));
    assert_eq!(app.sync_market(t1 + 500_000), Some(Duration::from_micros(100_000)));
    assert_eq!(app.sync_market(t1 + 600_000), None);
    assert_eq!((app.market.symbol(), app.market.latest()), (Some("000002"), None));
    wait_until(&mut app, "the chart of 000002", |a| {
        chart_complete(a, "000002") && a.market.latest().is_some_and(|d| d.symbol == "000002")
    });
    assert_eq!(gw.market_requests(), ["sub 600519", "unsub 600519", "sub 000002"]);

    // After a dropped connection the SDK subscribes again by itself and the chart reloads.
    let loads = gw.seen().iter().filter(|s| s.starts_with("bars 000002")).count();
    gw.drop_connections();
    wait_until(&mut app, "the disconnect", |a| {
        a.notices
            .newest_first()
            .any(|n| matches!(n.kind, NoticeKind::Disconnected(_)))
    });
    wait_until(&mut app, "the re-subscription", |_| gw.market_requests().len() == 4);
    assert_eq!(
        gw.market_requests()[3],
        "replace 000002",
        "sent by the SDK, not by the window"
    );
    wait_until(&mut app, "the reloaded chart", |a| {
        chart_complete(a, "000002") && gw.seen().iter().filter(|s| s.starts_with("bars 000002")).count() > loads
    });
    wait_until(
        &mut app,
        "a fresh value",
        |a| matches!(a.market.view(Some("000002"), now_us()), PriceLine::Value(v) if !v.stale),
    );

    // Logging out clears the price and the chart and sends no unsubscribe: closing the
    // connection ends the subscription at the gateway.
    app.logout();
    assert_eq!(app.market, MarketWatch::default());
    assert!(app.chart.symbol.is_none() && app.chart.bars.is_empty() && matches!(app.chart.load, ChartLoad::Idle));
    assert!(app.chart_load.is_none());
    assert_eq!(app.order_form, OrderForm::default());
    let deadline = Instant::now() + Duration::from_secs(10);
    while gw.seen().iter().filter(|s| *s == "end").count() < 2 {
        assert!(Instant::now() < deadline, "the connection did not end: {:?}", gw.seen());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        gw.market_requests(),
        ["sub 600519", "unsub 600519", "sub 000002", "replace 000002"]
    );
    let out = ctx.run(egui::RawInput::default(), |ctx| app.frame(ctx));
    assert!(!out.shapes.is_empty());
}

/// Types `symbol` into the order form and lets it settle, so the price and the chart follow it.
fn follow_symbol(app: &mut TradingApp, symbol: &str) {
    app.order_form.symbol = symbol.into();
    let t = now_us();
    let _ = app.sync_market(t);
    assert_eq!(app.sync_market(t + DEBOUNCE_US), None);
    assert_eq!(app.market.symbol(), Some(symbol));
}

/// Gives the app a moment, then checks that no bar request for `symbol` beyond `loads` was sent.
fn no_more_loads(app: &mut TradingApp, gw: &FakeGateway, symbol: &str, loads: usize) {
    let until = Instant::now() + Duration::from_millis(150);
    while Instant::now() < until {
        app.poll_chart();
        app.drain_events();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(gw.bar_loads(symbol), loads, "{:?}", gw.seen());
}

#[test]
fn the_chart_retries_failed_loads_and_reloads_missing_bars() {
    let gw = start_gateway();
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    let ctx = egui::Context::default();
    let mut app = TradingApp::new(
        &ctx,
        uncached(AppConfig::for_test(|_| None, dir.path())),
        Default::default(),
        None,
    );
    assert_eq!(
        app.chart.retry_us(),
        60_000_000,
        "KUNLUN_GUI_BARS_RETRY_S defaults to 60"
    );
    log_in(&mut app, &gw, &ca_file);
    assert_eq!(app.sync_chart(now_us()), None, "no symbol, nothing to load");

    // The bar store is unavailable: the day's load fails; the pushed value is drawn anyway.
    gw.bars_unavailable(true);
    follow_symbol(&mut app, "600519");
    wait_until(&mut app, "the failed load", |a| {
        a.chart.day == MD_DAY && matches!(a.chart.load, ChartLoad::Failed(_)) && a.chart_load.is_none()
    });
    let loads = gw.bar_loads("600519");
    assert_eq!(chart_bars(&app), vec![(15, 171_200, false)]);
    let failed_at = app.chart.retry_at_us.unwrap() - 1_000_000;
    let zh = crate::ui::chart::message(texts(Lang::ZhCn), &app.chart, failed_at).unwrap();
    assert_eq!(zh, "尝试加载价格数据中… 1 秒后重试");
    let en = crate::ui::chart::message(texts(Lang::En), &app.chart, failed_at).unwrap();
    assert_eq!(en, "Trying to load price data… retrying in 1 s");
    for lang in [Lang::En, Lang::ZhCn] {
        app.lang = lang;
        let out = ctx.run(egui::RawInput::default(), |ctx| app.frame(ctx));
        assert!(!out.shapes.is_empty());
    }

    // Tried again one second after the first failure, not before.
    let wait = app.sync_chart(failed_at).expect("a retry is scheduled");
    assert_eq!(wait, Duration::from_secs(1));
    let due = app.chart.retry_at_us.unwrap();
    assert_eq!(app.sync_chart(due - 1), Some(Duration::from_micros(1)));
    no_more_loads(&mut app, &gw, "600519", loads);
    assert_eq!(app.sync_chart(due), None);
    assert!(app.chart_load.is_some(), "the retry runs");
    assert_eq!(
        crate::ui::chart::message(texts(Lang::ZhCn), &app.chart, due).as_deref(),
        Some("尝试加载价格数据中…")
    );
    let before = now_us();
    wait_until(&mut app, "the second failure", |a| {
        a.chart.failures == 2 && a.chart_load.is_none()
    });
    assert_eq!(gw.bar_loads("600519"), loads + 1);
    // 1.3 times as long after the second failure.
    let next = app.chart.retry_at_us.unwrap();
    assert!(
        next >= before + 1_300_000 && next <= now_us() + 1_300_000,
        "{next} after {before}"
    );

    // The store is back: the next try succeeds, merges the pushed values, and the retries stop.
    gw.bars_unavailable(false);
    let due = app.chart.retry_at_us.unwrap();
    assert_eq!(app.sync_chart(due), None);
    wait_until(&mut app, "the chart of 600519", |a| chart_complete(a, "600519"));
    assert_eq!((app.chart.failures, app.chart.retry_at_us), (0, None));
    assert_eq!(gw.bar_loads("600519"), loads + 2);
    assert_eq!(app.sync_chart(due + 3_600_000_000), None);
    no_more_loads(&mut app, &gw, "600519", loads + 2);

    // A pushed 10:05 bar after 09:50 shows 09:55 and 10:00 missing: the day is loaded again one
    // interval after the last load.
    gw.push(md_value("600519", &md_bar(35, 171_500, false)));
    wait_until(&mut app, "the pushed 10:05 bar", |a| {
        chart_bars(a).last().is_some_and(|b| b.0 == 35)
    });
    let at = app.chart.retry_at_us.expect("a reload is scheduled");
    assert_eq!(at, due + 60_000_000, "one interval after the last load started");
    assert!(app.sync_chart(at - 1).is_some());
    no_more_loads(&mut app, &gw, "600519", loads + 2);
    assert_eq!(app.sync_chart(at), None);
    wait_until(&mut app, "the reload", |a| {
        matches!(a.chart.load, ChartLoad::Ready) && gw.bar_loads("600519") == loads + 3
    });
    let bars = chart_bars(&app);
    assert_eq!(bars.first(), Some(&(5, 170_500, true)));
    assert!(
        bars.contains(&(35, 171_500, false)),
        "the pushed bar stays after the reload: {bars:?}"
    );

    // Switching symbols drops the pending retry of the previous one.
    gw.bars_unavailable(true);
    follow_symbol(&mut app, "000001");
    wait_until(&mut app, "the failed load of 000001", |a| {
        a.chart.symbol.as_deref() == Some("000001")
            && a.chart.day == MD_DAY
            && matches!(a.chart.load, ChartLoad::Failed(_))
            && a.chart_load.is_none()
    });
    assert!(app.chart.retry_at_us.is_some());
    let failed = gw.bar_loads("000001");
    gw.bars_unavailable(false);
    follow_symbol(&mut app, "000002");
    wait_until(&mut app, "the chart of 000002", |a| chart_complete(a, "000002"));
    assert_eq!(app.chart.retry_at_us, None);
    assert_eq!(app.sync_chart(now_us() + 3_600_000_000), None);
    no_more_loads(&mut app, &gw, "000001", failed);

    // Logging out leaves nothing to retry; the interval stays as configured.
    app.logout();
    assert_eq!(
        (
            app.sync_chart(now_us() + 3_600_000_000),
            app.chart.retry_at_us,
            app.chart.retry_us()
        ),
        (None, None, 60_000_000)
    );
}

#[test]
fn a_short_history_shows_every_day_and_loads_no_more() {
    let gw = start_gateway();
    gw.history_days(3);
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    let ctx = egui::Context::default();
    // Retries wait one second at most, so the store's last word comes after the second load.
    let cfg = AppConfig::for_test(
        |k| (k == "KUNLUN_GUI_BARS_RETRY_S").then(|| "1".to_string()),
        dir.path(),
    );
    let mut app = TradingApp::new(&ctx, uncached(cfg), Default::default(), None);
    log_in(&mut app, &gw, &ca_file);
    follow_symbol(&mut app, "600519");
    wait_until(&mut app, "the short chart", |a| {
        a.chart.day == MD_DAY
            && matches!(a.chart.load, ChartLoad::Failed(_))
            && a.chart_load.is_none()
            && chart_bars(a).len() == 4
    });

    // Four dates where nine were asked for: the bars are drawn, but the store may still be
    // filling the history, so the load is tried again; the days not loaded say so.
    let (en, zh) = (texts(Lang::En), texts(Lang::ZhCn));
    assert!(matches!(
        app.chart.load,
        ChartLoad::Failed(LoadFailure::Short { dates: 4, window: 9 })
    ));
    let failed_at = app.chart.retry_at_us.unwrap() - 1_000_000;
    assert_eq!(
        crate::ui::chart::message(zh, &app.chart, failed_at).as_deref(),
        Some("尝试加载价格数据中… 1 秒后重试")
    );
    assert_eq!(
        (placeholder_note(en, &app.chart), placeholder_note(zh, &app.chart)),
        (Some("Loading…"), Some("读取中…"))
    );
    assert_eq!(days_loaded(zh, &app.chart).as_deref(), Some("已加载天数 4/6"));
    let loads = gw.bar_loads("600519");
    assert_eq!(app.sync_chart(app.chart.retry_at_us.unwrap()), None);
    wait_until(&mut app, "the second load", |a| {
        matches!(a.chart.load, ChartLoad::Ready)
    });
    assert_eq!(gw.bar_loads("600519"), loads + 1);

    // The same four dates after the longest wait: the store has no earlier bars, every date is
    // shown, and the five days viewed back from 12 bars after the newest bar (09:45) reach six
    // days, two of them placeholders in front of the shown ones.
    assert_eq!(
        (
            app.chart.exhausted(),
            app.chart.shown_days().len(),
            app.chart.first_shown(),
            app.chart.placeholder_days()
        ),
        (Some(4), 4, 0, 2)
    );
    assert_eq!(
        (
            app.chart.failures,
            app.chart.retry_at_us,
            crate::ui::chart::message(en, &app.chart, now_us())
        ),
        (0, None, None)
    );
    assert_eq!(days_loaded(en, &app.chart).as_deref(), Some("Days loaded 4/6"));
    assert_eq!(days_loaded(zh, &app.chart).as_deref(), Some("已加载天数 4/6"));
    assert_eq!(
        (placeholder_note(en, &app.chart), placeholder_note(zh, &app.chart)),
        (Some("No earlier data"), Some("无更早数据"))
    );
    assert_eq!(
        chart_title(en, Lang::En, &app.chart, &app.instruments),
        "600519 2026/10/28 (Wed) ~ 2026/11/2 (Mon) · M5"
    );

    // Twenty days viewed load nothing more.
    let loads = gw.bar_loads("600519");
    let view = app.chart.viewport().set_span(20.0);
    app.chart.set_viewport(view, now_us());
    assert_eq!(app.sync_chart(now_us() + WINDOW_DEBOUNCE_US), None);
    no_more_loads(&mut app, &gw, "600519", loads);
    assert_eq!(
        (app.chart.placeholder_days(), days_loaded(en, &app.chart).as_deref()),
        (17, Some("Days loaded 4/21"))
    );
    assert_eq!(placeholder_note(en, &app.chart), Some("No earlier data"));
    for lang in [Lang::En, Lang::ZhCn] {
        app.lang = lang;
        assert!(frame_shapes(&ctx, &mut app) > 0);
    }

    // Another symbol with the whole history forgets it and loads the days viewed.
    gw.history_days(HISTORY_DAYS);
    app.chart.set_viewport(ChartViewport::reset(5.0), now_us());
    follow_symbol(&mut app, "000002");
    wait_until(&mut app, "the chart of 000002", |a| chart_complete(a, "000002"));
    assert_eq!(
        (
            app.chart.exhausted(),
            app.chart.placeholder_days(),
            days_loaded(en, &app.chart),
            placeholder_note(en, &app.chart)
        ),
        (None, 0, None, None)
    );

    // Its history is in: viewing more days than the store's twenty finds its depth at once, with
    // no retries, and checks it once more after the retry interval (one second here).
    let loads = gw.bar_loads("000002");
    app.chart.set_viewport(app.chart.viewport().set_span(40.0), now_us());
    assert_eq!(app.sync_chart(now_us() + WINDOW_DEBOUNCE_US), None);
    wait_until(&mut app, "the store's depth", |a| {
        matches!(a.chart.load, ChartLoad::Ready) && a.chart.exhausted().is_some()
    });
    assert_eq!(
        (app.chart.failures, crate::ui::chart::message(en, &app.chart, now_us())),
        (0, None)
    );
    assert_eq!(
        (placeholder_note(en, &app.chart), placeholder_note(zh, &app.chart)),
        (Some("No earlier data"), Some("无更早数据"))
    );
    let check = app.chart.retry_at_us.expect("one check is scheduled");
    assert_eq!(app.sync_chart(check), None);
    assert_eq!(
        placeholder_note(zh, &app.chart),
        Some("无更早数据"),
        "the check is quiet"
    );
    wait_until(&mut app, "the check", |a| matches!(a.chart.load, ChartLoad::Ready));
    assert_eq!(
        (app.chart.retry_at_us, app.sync_chart(now_us() + 3_600_000_000)),
        (None, None)
    );
    no_more_loads(&mut app, &gw, "000002", loads + 2);
}

#[test]
fn the_pointer_pans_zooms_and_resets_the_chart() {
    let gw = start_gateway();
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    let ctx = egui::Context::default();
    let mut app = TradingApp::new(
        &ctx,
        uncached(AppConfig::for_test(|_| None, dir.path())),
        Default::default(),
        None,
    );
    log_in(&mut app, &gw, &ca_file);
    follow_symbol(&mut app, "600519");
    wait_until(&mut app, "the chart of 600519", |a| chart_complete(a, "600519"));
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let run = |app: &mut TradingApp, events: Vec<egui::Event>| {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ctx| app.frame(ctx),
        );
    };
    run(&mut app, vec![]);
    run(&mut app, vec![]);
    let plot = app.chart_plot.expect("the plot was drawn").rect;
    let at = plot.center();
    let (en, zh) = (texts(Lang::En), texts(Lang::ZhCn));
    let button = |pos: egui::Pos2, pressed: bool| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let loads = gw.bar_loads("600519");

    // Dragging two days and a half to the right shows earlier days: the viewport reaches nine
    // (its anchor lies 12 bars after the newest bar, 09:45, well before the day's end), two more
    // than the seven loaded, placeholders that say they are loading.
    let dx = 2.5 * plot.width() / 5.0;
    run(&mut app, vec![egui::Event::PointerMoved(at)]);
    run(&mut app, vec![button(at, true)]);
    run(
        &mut app,
        vec![egui::Event::PointerMoved(at + egui::vec2(dx / 2.0, 0.0))],
    );
    run(&mut app, vec![egui::Event::PointerMoved(at + egui::vec2(dx, 0.0))]);
    run(&mut app, vec![button(at + egui::vec2(dx, 0.0), false)]);
    let view = app.chart.viewport();
    assert!((view.offset - 2.5).abs() < 1e-3 && view.span == 5.0, "{view:?}");
    assert_eq!(
        (
            app.chart.needed_days(),
            app.chart.placeholder_days(),
            app.chart.wants_more()
        ),
        (9, 2, true)
    );
    assert_eq!(
        (placeholder_note(en, &app.chart), placeholder_note(zh, &app.chart)),
        (Some("Loading…"), Some("读取中…"))
    );
    assert_eq!(days_loaded(en, &app.chart), None, "the larger load still waits");
    assert_eq!(
        chart_title(en, Lang::En, &app.chart, &app.instruments),
        "600519 2026/10/23 (Fri) ~ 2026/10/28 (Wed) · M5"
    );

    // Once the viewport stayed unchanged the larger window loads, once.
    assert_eq!(app.sync_chart(now_us() + WINDOW_DEBOUNCE_US), None);
    wait_until(&mut app, "the larger window", |a| {
        matches!(a.chart.load, ChartLoad::Ready) && a.chart.shown_days().len() == usize::from(window_days(9))
    });
    assert_eq!(
        (
            app.chart.days(),
            app.chart.placeholder_days(),
            placeholder_note(en, &app.chart)
        ),
        (window_days(9), 0, None)
    );
    no_more_loads(&mut app, &gw, "600519", loads + 1);

    // Two notches of the wheel down show 1.15² times as many days; with "stick right" ticked (the
    // default) the right edge stays where it is, wherever the pointer is. Unticked, three notches
    // up show fewer, the time under the pointer staying where it is. Neither loads.
    let wheel = |notches: f32| egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, notches),
        modifiers: egui::Modifiers::NONE,
    };
    let anchor = f64::from((at.x - plot.left()) / plot.width());
    let under = |v: ChartViewport| v.offset + v.span * (1.0 - anchor);
    let before = app.chart.viewport();
    assert!(app.chart_view.stick_right);
    run(&mut app, vec![egui::Event::PointerMoved(at), wheel(-2.0)]);
    let out = app.chart.viewport();
    assert!(
        (out.span - 5.0 * 1.15f64.powi(2)).abs() < 1e-9 && (out.offset - before.offset).abs() < 1e-9,
        "{before:?} {out:?}"
    );
    app.chart_view.stick_right = false;
    run(&mut app, vec![wheel(3.0)]);
    let zoomed = app.chart.viewport();
    assert!(
        (zoomed.span - out.span / 1.15f64.powi(3)).abs() < 1e-9 && (under(zoomed) - under(out)).abs() < 1e-6,
        "{zoomed:?}"
    );
    app.chart_view.stick_right = true;
    let _ = app.sync_chart(now_us() + WINDOW_DEBOUNCE_US);
    no_more_loads(&mut app, &gw, "600519", loads + 1);

    // The arrow keys over the chart add and take whole days, the right edge kept.
    let key = |key: egui::Key, pressed: bool| egui::Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    run(&mut app, vec![key(egui::Key::ArrowLeft, true)]);
    run(&mut app, vec![key(egui::Key::ArrowLeft, false)]);
    assert_eq!(
        app.chart.viewport(),
        ChartViewport {
            span: zoomed.span.round() + 1.0,
            offset: zoomed.offset
        }
    );

    // Dragging down by a quarter of the plot moves the prices with the pointer, the days staying.
    assert!(
        !app.chart.price_zoom().is_shifted(),
        "the sideways drag moved no prices"
    );
    let (days, dy) = (app.chart.viewport(), plot.height() / 4.0);
    run(&mut app, vec![button(at, true)]);
    run(
        &mut app,
        vec![egui::Event::PointerMoved(at + egui::vec2(0.0, dy / 2.0))],
    );
    run(&mut app, vec![egui::Event::PointerMoved(at + egui::vec2(0.0, dy))]);
    run(&mut app, vec![button(at + egui::vec2(0.0, dy), false)]);
    assert!(
        (app.chart.price_zoom().shift() - 0.25).abs() < 1e-3 && app.chart.viewport() == days,
        "{:?}",
        app.chart.price_zoom()
    );
    run(&mut app, vec![egui::Event::PointerMoved(at)]);

    // A double click goes back to the five days of the settings at the newest bar and moves the
    // prices back to the middle.
    for pressed in [true, false, true, false] {
        run(&mut app, vec![button(at, pressed)]);
    }
    assert_eq!(app.chart.viewport(), ChartViewport::reset(5.0));
    assert!(!app.chart.price_zoom().is_shifted());
    assert_eq!(
        chart_title(en, Lang::En, &app.chart, &app.instruments),
        "600519 2026/10/26 (Mon) ~ 2026/11/2 (Mon) · M5"
    );
    let _ = app.sync_chart(now_us() + WINDOW_DEBOUNCE_US);
    no_more_loads(&mut app, &gw, "600519", loads + 1);
    assert_eq!(
        app.chart.shown_days().len(),
        usize::from(window_days(9)),
        "fewer days keep the loaded ones"
    );

    // A right click still puts the price at the pointer into the order form.
    run(&mut app, vec![]);
    let scale = app.chart_plot.expect("the plot was drawn");
    let right = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    app.order_form.price.clear();
    run(&mut app, vec![right(true)]);
    run(&mut app, vec![right(false)]);
    let expected = crate::model::chart::tick_price(
        crate::model::chart::value_at(at.y, scale.rect.top(), scale.rect.bottom(), scale.lo, scale.hi),
        2,
    )
    .unwrap();
    assert_eq!(
        app.order_form.price,
        crate::model::input::cna_price(expected).to_string()
    );
    assert_eq!(
        app.chart.viewport(),
        ChartViewport::reset(5.0),
        "a right click moves nothing"
    );
}

/// Shapes of one frame of `app`.
/// Runs frames of `input` until one asks the window for its pixels; returns how many frames ran and
/// what the screenshot was asked with.
fn until_screenshot(
    ctx: &egui::Context,
    app: &mut TradingApp,
    input: &dyn Fn() -> egui::RawInput,
) -> (usize, egui::UserData) {
    for n in 1..=usize::from(WAIT_FRAMES) + 3 {
        let out = ctx.run(input(), |ctx| app.frame(ctx));
        if let Some(asked) = screenshot_asked(&out) {
            return (n, asked);
        }
    }
    panic!("the window was not asked for its pixels");
}

/// What a frame asked the window's screenshot with, if it did.
fn screenshot_asked(out: &egui::FullOutput) -> Option<egui::UserData> {
    out.viewport_output
        .values()
        .flat_map(|v| v.commands.iter())
        .find_map(|c| match c {
            egui::ViewportCommand::Screenshot(asked) => Some(asked.clone()),
            _ => None,
        })
}

/// The image a frame put on the clipboard, if it did.
fn copied_image(out: &egui::FullOutput) -> Option<egui::ColorImage> {
    out.platform_output.commands.iter().find_map(|c| match c {
        egui::OutputCommand::CopyImage(image) => Some(image.clone()),
        _ => None,
    })
}

/// The pixel at (`x`, `y`) of the window's pixels in [`window_pixels`], with `alpha`.
fn shot_pixel(x: usize, y: usize, alpha: u8) -> egui::Color32 {
    egui::Color32::from_rgba_premultiplied((x % 251) as u8, (y % 251) as u8, 7, alpha)
}

/// The window's reply to a screenshot asked with `asked`: `size` pixels telling their place, with
/// an alpha of 0 the screenshot must not keep.
fn window_pixels(asked: egui::UserData, size: [usize; 2]) -> egui::Event {
    let pixels = (0..size[1])
        .flat_map(|y| (0..size[0]).map(move |x| shot_pixel(x, y, 0)))
        .collect();
    let image = Arc::new(egui::ColorImage::new(size, pixels));
    egui::Event::Screenshot {
        viewport_id: egui::ViewportId::ROOT,
        user_data: asked,
        image,
    }
}

fn frame_shapes(ctx: &egui::Context, app: &mut TradingApp) -> usize {
    ctx.run(egui::RawInput::default(), |ctx| app.frame(ctx)).shapes.len()
}

#[test]
fn the_chart_draws_the_volume_profile_and_the_volume_tone() {
    let gw = start_gateway();
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    let ctx = egui::Context::default();
    let vars = [("KUNLUN_GUI_VOL_MA", "2"), ("KUNLUN_GUI_VP_WIDTH", "40")];
    let cfg = AppConfig::for_test(
        |k| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string()),
        dir.path(),
    );
    let mut app = TradingApp::new(&ctx, uncached(cfg), Default::default(), None);
    let view = app.chart_view;
    assert_eq!(
        (
            view.days,
            view.vp_enabled,
            view.tone_enabled,
            view.vp,
            view.vp_width,
            view.tone.ma_len
        ),
        (5, true, true, VpParams::default(), 0.4, 2)
    );
    assert_eq!(
        (app.chart.days(), app.chart.warmup()),
        (7, 2),
        "an average of two bars still loads two warm-up days"
    );
    // One bar on each side finds swing points among the fake's few bars.
    app.chart_view.vp = VpParams {
        left: 1,
        right: 1,
        ..VpParams::default()
    };
    log_in(&mut app, &gw, &ca_file);
    follow_symbol(&mut app, "600519");
    wait_until(&mut app, "the chart of 600519", |a| chart_complete(a, "600519"));

    // 09:50 completes below the open, 09:55 trades five times as much, 10:00 a tenth of the
    // usual, 10:05 forms.
    let pushed = [
        BarItem {
            volume: 1_000,
            ..md_bar(20, 169_500, true)
        },
        BarItem {
            volume: 5_000,
            ..md_bar(25, 170_200, true)
        },
        BarItem {
            volume: 100,
            ..md_bar(30, 170_100, true)
        },
        BarItem {
            volume: 300,
            ..md_bar(35, 170_300, false)
        },
    ];
    for bar in &pushed {
        gw.push(md_value("600519", bar));
    }
    wait_until(&mut app, "the pushed bars", |a| {
        chart_bars(a).last() == Some(&(35, 170_300, false))
    });
    assert_eq!(chart_bars(&app).len(), 7);
    let loads = gw.bar_loads("600519");

    // Over every loaded bar, warm-up days included: 09:45 is a swing high, 09:50 a swing low and
    // 09:55 a swing high; the forming 10:05 bar confirms nothing.
    let view = app.chart_view;
    let ind = app
        .chart
        .indicators(&view.vp, &view.tone)
        .expect("indicators of the loaded bars")
        .clone();
    let bars = app.chart.bars.clone();
    let md = bars.len() - 7;
    assert_eq!(ind.tones.len(), bars.len());
    assert_eq!(
        ind.profiles
            .pivots
            .iter()
            .map(|p| (p.index - md, p.high, p.low))
            .collect::<Vec<_>>(),
        vec![(2, true, false), (3, false, true), (4, true, false)]
    );
    assert_eq!(
        ind.profiles
            .segments
            .iter()
            .map(|s| (s.x1 - md, s.x2 - md))
            .collect::<Vec<_>>(),
        vec![(2, 3), (3, 4)]
    );
    assert_eq!(
        ind.profiles.developing.as_ref().map(|s| (s.x1 - md, s.x2 - md)),
        Some((4, 6))
    );
    // Averages of two bars: 3,000 for 09:55, 2,550 for 10:00; every other final bar is normal.
    assert_eq!(ind.tones[md + 4..], [Some(Tone::Heavy), Some(Tone::Light), None]);
    assert!(ind.tones[..md + 4].iter().all(|t| *t == Some(Tone::Normal)));

    // The hover lines. 09:45 to 09:50: 25 rows of 0.72 from 1695.00; 09:50 adds 144 to rows 0
    // to 6, 09:45 adds 55.38 to rows 6 to 24, so row 6 is the point of control (its middle
    // 1699.68) and the value area grows down to row 0, then up to row 13 (1705.08).
    let (en, zh) = (texts(Lang::En), texts(Lang::ZhCn));
    assert_eq!(
        segment_line(en, &ind, &bars, md + 2).as_deref(),
        Some("Segment 11/2 09:45–11/2 09:50 · 2 bars · POC 1699.68 · VA 1695.00–1705.08 · Vol 20")
    );
    assert_eq!(
        segment_line(zh, &ind, &bars, md + 2).as_deref(),
        Some("区段 11/2 09:45–11/2 09:50 · 2 根 · POC 1699.68 · 价值区 1695.00–1705.08 · 量 20")
    );
    let developing = segment_line(en, &ind, &bars, md + 5).unwrap();
    assert!(
        developing.starts_with("Developing · Segment 11/2 09:55–11/2 10:05 · 3 bars · POC ")
            && developing.ends_with(" · Vol 54"),
        "{developing}"
    );
    assert!(
        segment_line(zh, &ind, &bars, md + 4)
            .unwrap()
            .starts_with("发展中 · 区段 11/2 09:55"),
        "a swing point shows the segment it starts"
    );
    assert_eq!(
        segment_line(en, &ind, &bars, md + 1),
        None,
        "before the first swing point"
    );
    assert_eq!(
        tone_text(en, &ind, &bars, 2, md + 4).as_deref(),
        Some("Vol/MA 1.67× Heavy")
    );
    assert_eq!(
        tone_text(zh, &ind, &bars, 2, md + 5).as_deref(),
        Some("量/均量 0.04× 缩量")
    );
    assert_eq!(tone_text(en, &ind, &bars, 2, md + 1).as_deref(), Some("Vol/MA 1.00×"));
    assert_eq!(tone_text(en, &ind, &bars, 2, md + 6), None, "a forming bar has no tone");

    // Both languages draw; switching the profile and the tone off draws less and loads nothing.
    for lang in [Lang::En, Lang::ZhCn] {
        app.lang = lang;
        assert!(frame_shapes(&ctx, &mut app) > 0);
    }
    let both = frame_shapes(&ctx, &mut app);
    app.chart_view.tone_enabled = false;
    app.chart_view.vp_enabled = false;
    let neither = frame_shapes(&ctx, &mut app);
    assert!(
        neither < both,
        "{neither} shapes without the profile and the tone, {both} with them"
    );
    app.chart_view.vp_enabled = true;
    assert!(frame_shapes(&ctx, &mut app) > neither);
    no_more_loads(&mut app, &gw, "600519", loads);
    assert_eq!(
        app.chart.computed_indicators(&app.chart_view.vp, &app.chart_view.tone),
        Some(&ind),
        "the bars did not change"
    );

    // The crosshair: frames with the pointer over the plot draw more; a right click puts the
    // price at the pointer, rounded to the tick, into the order form.
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let input = |events: Vec<egui::Event>| egui::RawInput {
        screen_rect: Some(screen),
        events,
        ..Default::default()
    };
    let run =
        |app: &mut TradingApp, events: Vec<egui::Event>| ctx.run(input(events), |ctx| app.frame(ctx)).shapes.len();
    run(&mut app, vec![]);
    let without = run(&mut app, vec![]);
    let scale = app.chart_plot.expect("the plot was drawn");
    let at = scale.rect.center() + egui::vec2(0.0, scale.rect.height() / 4.0);
    run(&mut app, vec![egui::Event::PointerMoved(at)]);
    let over = run(&mut app, vec![]);
    assert!(over > without, "{over} shapes with the crosshair, {without} without");
    app.order_form.price.clear();
    let button = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    run(&mut app, vec![button(true)]);
    run(&mut app, vec![button(false)]);
    let expected = crate::model::chart::tick_price(
        crate::model::chart::value_at(at.y, scale.rect.top(), scale.rect.bottom(), scale.lo, scale.hi),
        2,
    )
    .unwrap();
    assert_eq!(
        app.order_form.price,
        crate::model::input::cna_price(expected).to_string()
    );
    assert!(
        app.order_form.price.split('.').nth(1).is_some_and(|d| d.len() == 2),
        "{}",
        app.order_form.price
    );
    let p: f64 = app.order_form.price.parse().unwrap();
    assert!(p > scale.lo && p < scale.hi, "{p} inside {}..{}", scale.lo, scale.hi);

    // Open orders of the symbol: a buy inside the price range is a red line across the plot with
    // its label; a sell above the range has its label only.
    let painted = |app: &mut TradingApp| {
        let out = ctx.run(input(vec![]), |ctx| app.frame(ctx));
        let (mut labels, mut buy_lines, mut sell_lines) = (Vec::new(), 0, 0);
        let mut shapes: Vec<egui::Shape> = out.shapes.into_iter().map(|c| c.shape).collect();
        while let Some(shape) = shapes.pop() {
            match shape {
                egui::Shape::Vec(v) => shapes.extend(v),
                egui::Shape::Text(t) => labels.push((t.galley.text().to_string(), t.pos.x)),
                egui::Shape::LineSegment { points, stroke } if points[0].y == points[1].y => {
                    buy_lines += usize::from(stroke.color == crate::theme::BUY);
                    sell_lines += usize::from(stroke.color == crate::theme::SELL);
                }
                _ => {}
            }
        }
        (labels, buy_lines, sell_lines)
    };
    // The day's snapshot of the fake holds a sell of 600519 at 1688.00 already.
    let (labels, buy_lines, sell_lines) = painted(&mut app);
    let has = |labels: &[(String, f32)], text: &str| labels.iter().any(|(l, _)| l == text);
    assert!(has(&labels, "2@1688.00") && !has(&labels, "3@1700.00"), "{labels:?}");
    let limit =
        |side, cents, qty| NewOrderRequest::limit(Market::CnA, "600519", side, Price::new(cents, 2).unwrap(), qty);
    app.orders
        .on_order_sent(9_001, &limit(Side::Buy, 170_000, 300), now_us());
    app.orders
        .on_order_sent(9_002, &limit(Side::Sell, 180_000, 100), now_us());
    let (labels, buy, sell) = painted(&mut app);
    assert!(has(&labels, "3@1700.00") && has(&labels, "1@1800.00"), "{labels:?}");
    // The labels sit at the plot's right end, in the room right of the newest bar.
    let plot = app.chart_plot.expect("the plot was drawn").rect;
    for (text, x) in labels.iter().filter(|(l, _)| l.contains('@') && !l.contains(' ')) {
        assert!(*x > plot.center().x && *x < plot.right(), "{text} at {x} in {plot:?}");
    }
    assert_eq!(
        (buy, sell),
        (buy_lines + 1, sell_lines),
        "a line for the buy, none for the sell above the range"
    );

    // Stick right: a plot moved back from the newest bar and left there goes back to it, its span
    // kept; unticked it stays.
    assert!(app.chart_view.stick_right, "ticked unless configured");
    let stick = crate::model::chart::STICK_RIGHT_US;
    app.chart
        .set_viewport(app.chart.viewport().pan_days(1.0), now_us() - stick);
    let back = app.chart.viewport();
    assert!(back.offset > 0.0);
    run(&mut app, vec![]);
    assert_eq!(app.chart.viewport(), back.latest());
    app.chart_view.stick_right = false;
    app.chart.set_viewport(back, now_us() - stick);
    run(&mut app, vec![]);
    assert_eq!(app.chart.viewport(), back);
    app.chart_view.stick_right = true;
    app.chart.set_viewport(back.pan_days(0.5), now_us());
    let moved = app.chart.viewport();
    run(&mut app, vec![]);
    assert_eq!(app.chart.viewport(), moved, "just moved: it waits");

    // A screenshot of the price chart is the part of the window the chart was drawn in, opaque.
    shots::pick(&mut app, ShotTarget::Chart, ShotAction::Copy, &ctx);
    let (_, asked) = until_screenshot(&ctx, &mut app, &|| input(vec![]));
    let chart = app.screenshots.chart_rect.expect("the chart was drawn");
    let out = ctx.run(input(vec![window_pixels(asked, [1400, 900])]), |ctx| app.frame(ctx));
    let copied = copied_image(&out).expect("the chart was copied");
    assert_eq!(
        copied.size,
        [chart.width().round() as usize, chart.height().round() as usize]
    );
    let (x, y) = (chart.min.x.round() as usize, chart.min.y.round() as usize);
    assert_eq!(
        copied.pixels[0],
        shot_pixel(x, y, 255),
        "its top left corner is the chart's"
    );
    assert_eq!(app.screenshots.outcome(), Some(&ShotOutcome::Copied));

    // The view stays after a logout, and so does the viewport's span, at the newest day's end.
    let panned = app.chart.viewport().set_span(7.0).pan_days(2.0);
    app.chart.set_viewport(panned, now_us());
    let view = app.chart_view;
    app.logout();
    assert_eq!(app.chart_view, view);
    assert_eq!(
        (app.chart.viewport(), app.chart.days(), app.chart.warmup()),
        (ChartViewport::reset(7.0), window_days(7), 2)
    );
    assert!(frame_shapes(&ctx, &mut app) > 0);
}

/// A year of 5-minute bars up to the market-data day: 252 trading weekdays of 48 complete bars,
/// the price walking up and down, the volumes varying.
fn a_year_of_bars() -> Vec<BarItem> {
    let axis = TradingAxis::cna();
    let (mut close, mut seed) = (170_000i64, 7u64);
    let mut bars = Vec::new();
    for k in (0..252).rev() {
        for end in axis.bar_ends(weekdays_back(MD_DAY, k).unwrap()) {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let open = close;
            close = (close + ((seed >> 33) % 41) as i64 - 20).max(1_000);
            let wick = ((seed >> 50) % 15) as i64;
            let (high, low) = (open.max(close) + wick, open.min(close) - wick);
            bars.push(BarItem {
                bar_end_us: end,
                open: px(open),
                high: px(high),
                low: px(low),
                close: px(close),
                volume: 500 + (seed >> 40) % 5_000,
                is_final: true,
            });
        }
    }
    bars
}

/// One frame of the panels of a session (forms, tabs, chart), for the tests that give the chart its
/// bars without logging in: logged out, [`TradingApp::frame`] draws the login block alone, and
/// what it does besides drawing waits for a session.
fn session_frame(ctx: &egui::Context, app: &mut TradingApp, input: egui::RawInput) -> egui::FullOutput {
    ctx.run(input, |ctx| app.trading_panels(ctx))
}

#[test]
fn a_frame_of_a_year_of_bars() {
    let ctx = egui::Context::default();
    let dir = tempfile::tempdir().unwrap();
    let mut app = TradingApp::new(
        &ctx,
        uncached(AppConfig::for_test(|_| None, dir.path())),
        Default::default(),
        None,
    );
    let t = now_us();
    app.chart.set_viewport(ChartViewport::reset(250.0), t);
    let req = app.chart.follow(Some("600519".into()), MD_DAY, t).unwrap();
    assert_eq!((req.days, req.warmup), (250, 2));
    let bars = a_year_of_bars();
    let n = bars.len();
    let loaded = kunlun_client::BarsCollection {
        bars,
        pages: 14,
        end: kunlun_client::BarsEnd::Complete,
        result: 0,
        reject_code: 0,
        next_cursor_us: 0,
    };
    assert!(app.chart.on_loaded(&req, Ok(loaded), t));
    assert_eq!(
        (
            app.chart.shown_days().len(),
            app.chart.first_shown(),
            app.chart.exhausted()
        ),
        (250, 96, None)
    );

    // One frame as the window draws it: the pass and the tessellation of its shapes. The first
    // computes the indicators; with the pointer over the plot the crosshair is drawn as well.
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let frame = |app: &mut TradingApp, events: Vec<egui::Event>| {
        let started = Instant::now();
        let out = session_frame(
            &ctx,
            app,
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
        );
        let shapes = out.shapes.len();
        let meshes = ctx.tessellate(out.shapes, out.pixels_per_point).len();
        (started.elapsed(), shapes, meshes)
    };
    let (first, _, _) = frame(&mut app, vec![]);
    let plot = app.chart_plot.expect("the plot was drawn").rect;
    let (plain, shapes, meshes) = frame(&mut app, vec![]);
    let (hovered, _, _) = frame(&mut app, vec![egui::Event::PointerMoved(plot.center())]);
    let (again, _, _) = frame(&mut app, vec![]);
    eprintln!(
        "chart.frame bars={n} days_viewed=250 plot_px={:.0} first_ms={:.1} frame_ms={:.1} hovered_ms={:.1} again_ms={:.1} shapes={shapes} meshes={meshes}",
        plot.width(),
        first.as_secs_f64() * 1e3,
        plain.as_secs_f64() * 1e3,
        hovered.as_secs_f64() * 1e3,
        again.as_secs_f64() * 1e3
    );
    assert!(shapes > 0 && meshes > 0);
}

/// What one frame of `app` on a 1400 × 900 screen drew in `color`, the average cost's, in drawing
/// order: horizontal lines, the EC labels (`EC …`) and 1dEC labels (`1dEC …`), boxes framed in it
/// and triangles filled with it; the horizontal lines of either side's colour; and the dashes and
/// labels (`ECT …`) of the EC target in its colour.
#[derive(Debug, Default)]
struct CostDrawn {
    /// Drawing order, height, width, left and right end
    lines: Vec<(usize, f32, f32, f32, f32)>,
    /// Drawing order, text, rectangle, colour
    labels: Vec<(usize, String, egui::Rect, egui::Color32)>,
    /// Drawing order, text, rectangle, colour of the 1dEC labels
    day_labels: Vec<(usize, String, egui::Rect, egui::Color32)>,
    /// Rectangle and fill
    boxes: Vec<(egui::Rect, egui::Color32)>,
    triangles: usize,
    /// Drawing order, height, width
    order_lines: Vec<(usize, f32, f32)>,
    /// Drawing order, height, width, left and right end of each dash of the EC target
    target_dashes: Vec<(usize, f32, f32, f32, f32)>,
    /// Drawing order, text, rectangle, colour of the EC target's label
    target_labels: Vec<(usize, String, egui::Rect, egui::Color32)>,
}

fn cost_drawn(ctx: &egui::Context, app: &mut TradingApp, color: egui::Color32) -> CostDrawn {
    fn flatten(shape: egui::Shape, into: &mut Vec<egui::Shape>) {
        match shape {
            egui::Shape::Vec(v) => v.into_iter().for_each(|s| flatten(s, into)),
            s => into.push(s),
        }
    }
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let out = session_frame(
        ctx,
        app,
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
    );
    let mut shapes = Vec::new();
    for clipped in out.shapes {
        flatten(clipped.shape, &mut shapes);
    }
    let yellow = crate::theme::target_cost_line(ctx.style().visuals.dark_mode);
    let mut drawn = CostDrawn::default();
    for (i, shape) in shapes.into_iter().enumerate() {
        match shape {
            egui::Shape::LineSegment { points, stroke } if points[0].y == points[1].y => {
                let (left, right) = (points[0].x.min(points[1].x), points[0].x.max(points[1].x));
                if stroke.color == color {
                    drawn.lines.push((i, points[0].y, stroke.width, left, right));
                } else if stroke.color == yellow {
                    drawn.target_dashes.push((i, points[0].y, stroke.width, left, right));
                } else if stroke.color == crate::theme::BUY || stroke.color == crate::theme::SELL {
                    drawn.order_lines.push((i, points[0].y, stroke.width));
                }
            }
            egui::Shape::Text(t) if t.galley.text().starts_with("EC ") => {
                drawn.labels.push((
                    i,
                    t.galley.text().to_string(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                    t.fallback_color,
                ));
            }
            egui::Shape::Text(t) if t.galley.text().starts_with("1dEC ") => {
                drawn.day_labels.push((
                    i,
                    t.galley.text().to_string(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                    t.fallback_color,
                ));
            }
            egui::Shape::Text(t) if t.galley.text().starts_with("ECT ") => {
                drawn.target_labels.push((
                    i,
                    t.galley.text().to_string(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                    t.fallback_color,
                ));
            }
            egui::Shape::Rect(r) if r.stroke.color == color => drawn.boxes.push((r.rect, r.fill)),
            egui::Shape::Path(p) if p.fill == color && p.points.len() == 3 => drawn.triangles += 1,
            _ => {}
        }
    }
    drawn
}

#[test]
fn the_chart_draws_the_average_cost_of_the_position_in_its_symbol() {
    let ctx = egui::Context::default();
    let dir = tempfile::tempdir().unwrap();
    let mut app = TradingApp::new(
        &ctx,
        uncached(AppConfig::for_test(|_| None, dir.path())),
        Default::default(),
        None,
    );
    let t = now_us();
    let req = app.chart.follow(Some("600519".into()), MD_DAY, t).unwrap();
    let loaded = kunlun_client::BarsCollection {
        bars: a_year_of_bars(),
        pages: 14,
        end: kunlun_client::BarsEnd::Complete,
        result: 0,
        reject_code: 0,
        next_cursor_us: 0,
    };
    assert!(app.chart.on_loaded(&req, Ok(loaded), t));
    let visuals = ctx.style().visuals.clone();
    let (orange, background) = (crate::theme::cost_line(visuals.dark_mode), visuals.panel_fill);

    // Without a position: neither line nor label.
    let none = cost_drawn(&ctx, &mut app, orange);
    assert!(
        none.lines.is_empty() && none.labels.is_empty() && none.boxes.is_empty(),
        "{none:?}"
    );
    assert!(
        none.target_dashes.is_empty() && none.target_labels.is_empty(),
        "no orders, no EC target: {none:?}"
    );
    let scale = app.chart_plot.expect("the plot was drawn");
    let (plot, lo, hi) = (scale.rect, scale.lo, scale.hi);
    let y_of = |cents: i64| plot.bottom() - ((cents as f64 / 100.0 - lo) / (hi - lo)) as f32 * plot.height();
    let text = |lots: &str, cents: i64| format!("EC {lots}@{}", crate::model::input::cna_price(px(cents)));
    let mid = ((lo + hi) * 50.0).round() as i64;

    // 28 lots long at a cost inside the price range: one orange line across the whole plot, twice
    // as thick as an order line, its label just below it at the middle of the plot, orange in a box
    // of the chart's background framed in orange.
    app.positions.snapshots = vec![held("600519", 2_800, mid)];
    let long = cost_drawn(&ctx, &mut app, orange);
    let [(_, y, width, left, right)] = long.lines[..] else {
        panic!("one cost line: {long:?}")
    };
    assert!(
        (y - y_of(mid)).abs() < 0.5 && width == 2.0 && left == plot.left() && right == plot.right(),
        "{long:?} in {plot:?}"
    );
    let [(_, ref label, r, color)] = long.labels[..] else {
        panic!("one cost label: {long:?}")
    };
    assert_eq!((label.as_str(), color), (text("28", mid).as_str(), orange));
    assert!(r.top() > y && r.top() - y < 8.0, "{r:?} below {y}");
    assert!(
        (r.center().x - plot.center().x).abs() < 1.0,
        "{r:?} centred on {plot:?}"
    );
    assert!(
        long.boxes
            .iter()
            .any(|(b, fill)| b.contains_rect(r) && *fill == background),
        "{long:?}"
    );
    assert_eq!(long.triangles, 0);
    assert_eq!(
        (app.chart_plot.unwrap().lo, app.chart_plot.unwrap().hi),
        (lo, hi),
        "the price range stays"
    );
    assert!(long.day_labels.is_empty(), "no fills of the day, no 1dEC: {long:?}");

    // 10 lots bought today a cent under the cost: a second orange line across the plot, half as
    // thick, under the EC line, labelled `1dEC 10@…` in the same box, moved beside the EC label it
    // would cover.
    app.positions.snapshots[0].trading_day = crate::model::positions::shanghai_day(now_us()).unwrap();
    let day_cents = mid - 1;
    app.positions.intraday = vec![Some(IntradayFigures {
        open_qty: 1_000,
        open_cost: Amount::per_unit(&px(day_cents)).saturating_mul_qty(1_000),
        ..IntradayFigures::default()
    })];
    app.day_costs.take(&app.positions.rows(&app.live, now_us(), 0));
    let with_day = cost_drawn(&ctx, &mut app, orange);
    let [(_, ec_y, ec_width, ..), (_, day_y, day_width, day_left, day_right)] = with_day.lines[..] else {
        panic!("EC and 1dEC lines: {with_day:?}")
    };
    assert!((ec_y - y_of(mid)).abs() < 0.5 && ec_width == 2.0, "{with_day:?}");
    assert!(
        (day_y - y_of(day_cents)).abs() < 0.5
            && day_width == 1.0
            && day_left == plot.left()
            && day_right == plot.right(),
        "{with_day:?}"
    );
    let ec_label = with_day.labels[0].2;
    let [(_, ref label, r, color)] = with_day.day_labels[..] else {
        panic!("one 1dEC label: {with_day:?}")
    };
    assert_eq!(
        (label.as_str(), color),
        (
            format!("1dEC 10@{}", crate::model::input::cna_price(px(day_cents))).as_str(),
            orange
        )
    );
    assert!(
        !r.intersects(ec_label) && r.left() > ec_label.right() && (r.top() - ec_label.top()).abs() < 2.0,
        "{r:?} beside {ec_label:?}"
    );
    assert!(
        with_day
            .boxes
            .iter()
            .any(|(b, fill)| b.contains_rect(r) && *fill == background),
        "{with_day:?}"
    );
    app.positions.intraday.clear();
    app.day_costs = DayCosts::default();
    app.positions.snapshots[0].trading_day = MD_DAY;

    // An order line keeps its own line and label: the cost line lies under it, the cost label
    // over it.
    let order_cents = mid + ((hi - lo) * 10.0) as i64;
    app.orders.on_order_sent(
        9_001,
        &NewOrderRequest::limit(Market::CnA, "600519", Side::Buy, px(order_cents), 300),
        now_us(),
    );
    let with_order = cost_drawn(&ctx, &mut app, orange);
    let [(order_at, order_y, order_width)] = with_order.order_lines[..] else {
        panic!("one order line: {with_order:?}")
    };
    assert!(
        (order_y - y_of(order_cents)).abs() < 0.5 && order_width == 1.0,
        "{with_order:?}"
    );
    let (line_at, label_at) = (with_order.lines[0].0, with_order.labels[0].0);
    assert!(
        line_at < order_at && order_at < label_at,
        "cost line {line_at}, order line {order_at}, cost label {label_at}"
    );
    // The order makes an EC target: 28 lots at the cost and 3 more at the order's price, a yellow
    // dashed line as thick as the cost line across the plot, its label beside the cost label.
    let target_cents = (2_800 * mid + 300 * order_cents + 1_550) / 3_100;
    let dashes = &with_order.target_dashes;
    assert!(dashes.len() > 10, "dashed: {with_order:?}");
    // The line sits at the target itself, the label shows it in cents.
    let exact = (2_800 * mid + 300 * order_cents) as f64 / 3_100.0 / 100.0;
    let y_target = plot.bottom() - ((exact - lo) / (hi - lo)) as f32 * plot.height();
    assert!(
        dashes
            .iter()
            .all(|(_, y, w, ..)| (y - y_target).abs() < 0.5 && *w == 2.0),
        "{dashes:?} at {y_target}"
    );
    let (first, last) = (
        dashes.iter().map(|d| d.3).fold(f32::MAX, f32::min),
        dashes.iter().map(|d| d.4).fold(f32::MIN, f32::max),
    );
    assert!(
        first - plot.left() < 1.0 && plot.right() - last < 9.0,
        "{first}–{last} across {plot:?}"
    );
    let [(target_at, ref target_label, target_r, target_color)] = with_order.target_labels[..] else {
        panic!("one ECT label: {with_order:?}")
    };
    let cents = |c: i64| format!("{}.{:02}", c / 100, c % 100);
    assert_eq!(
        (target_label.as_str(), target_color),
        (
            format!("ECT 31@{}", cents(target_cents)).as_str(),
            crate::theme::target_cost_line(visuals.dark_mode)
        )
    );
    assert!(
        !target_r.intersects(with_order.labels[0].2) && dashes[0].0 < order_at && order_at < target_at,
        "{with_order:?}"
    );
    app.orders.clear();
    let gone = cost_drawn(&ctx, &mut app, orange);
    assert!(
        gone.target_dashes.is_empty() && gone.target_labels.is_empty() && gone.lines.len() == 1,
        "no orders left, no EC target: {gone:?}"
    );

    // 3 lots short: the label just above the line.
    app.positions.snapshots = vec![held("600519", -300, mid)];
    let short = cost_drawn(&ctx, &mut app, orange);
    let [(_, y, ..)] = short.lines[..] else {
        panic!("one cost line: {short:?}")
    };
    let [(_, ref label, r, _)] = short.labels[..] else {
        panic!("one cost label: {short:?}")
    };
    assert_eq!(label, &text("-3", mid));
    assert!(r.bottom() < y && y - r.bottom() < 8.0, "{r:?} above {y}");
    assert!((r.center().x - plot.center().x).abs() < 1.0);

    // A cost above the range: no line, the label at the middle of the plot's top edge with a
    // triangle; below the range, at its bottom edge. The range does not change for it.
    let above = (hi * 100.0).ceil() as i64 + 500;
    app.positions.snapshots = vec![held("600519", 2_800, above)];
    let up = cost_drawn(&ctx, &mut app, orange);
    let [(_, ref label, r, _)] = up.labels[..] else {
        panic!("one cost label: {up:?}")
    };
    assert!(up.lines.is_empty() && up.triangles == 1, "{up:?}");
    assert_eq!(label, &text("28", above));
    assert!(
        r.top() >= plot.top() && r.top() - plot.top() < 6.0,
        "{r:?} at the top of {plot:?}"
    );
    assert!(
        (r.center().x - plot.center().x).abs() < 6.0,
        "{r:?} centred on {plot:?}"
    );
    let below = (lo * 100.0).floor() as i64 - 500;
    app.positions.snapshots = vec![held("600519", -300, below)];
    let down = cost_drawn(&ctx, &mut app, orange);
    let [(_, ref label, r, _)] = down.labels[..] else {
        panic!("one cost label: {down:?}")
    };
    assert!(down.lines.is_empty() && down.triangles == 1, "{down:?}");
    assert_eq!(label, &text("-3", below));
    assert!(
        r.bottom() <= plot.bottom() && plot.bottom() - r.bottom() < 6.0,
        "{r:?} at the bottom of {plot:?}"
    );
    assert_eq!(
        (app.chart_plot.unwrap().lo, app.chart_plot.unwrap().hi),
        (lo, hi),
        "the price range stays"
    );

    // Closed, held in another symbol only, or held on margin: nothing.
    let closed = PositionSnapshot {
        qty: 0,
        avg_cost: None,
        avg_px: None,
        ..held("600519", 2_800, mid)
    };
    let mut margin = held("600519", 2_800, mid);
    margin.trade_class = TradeClass::MarginBuy;
    for snapshots in [vec![closed], vec![held("000001", 10_000, mid)], vec![margin]] {
        app.positions.snapshots = snapshots;
        let gone = cost_drawn(&ctx, &mut app, orange);
        assert!(
            gone.lines.is_empty() && gone.labels.is_empty() && gone.boxes.is_empty(),
            "{gone:?}"
        );
    }
}

#[test]
fn env_password_prefills_the_form_and_returns_after_each_attempt() {
    let gw = start_gateway();
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();

    let ctx = egui::Context::default();
    let vars = [("KUNLUN_ACCOUNT", ACCOUNT), ("KUNLUN_PASSWORD", "wrong")];
    let cfg = AppConfig::for_test(
        |k| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string()),
        dir.path(),
    );
    let mut app = TradingApp::new(&ctx, uncached(cfg), Default::default(), None);
    assert_eq!(
        (app.login.account.as_str(), app.login.password.as_str()),
        (ACCOUNT, "wrong")
    );
    app.cfg.connection = ConnectionConfig::for_test(&gw.addr, &ca_file, &[]);

    // The preset password is sent, rejected, and back in the form for the next attempt.
    app.start_login();
    assert!(app.login.password.is_empty());
    wait_until(&mut app, "the rejected login", |a| {
        matches!(a.conn, Conn::Idle) && a.login.error.is_some()
    });
    assert_eq!(app.login.password, "wrong");

    // A password typed over the preset one wins; logging out restores the preset.
    app.login.password = PASSWORD.into();
    app.start_login();
    wait_until(&mut app, "the login", |a| {
        a.session().and_then(|s| s.session_id()) == Some(SESSION_ID)
    });
    assert!(app.login.password.is_empty());
    app.logout();
    assert_eq!(app.login.password, "wrong");
}

#[test]
fn queued_orders_of_the_account_are_asked_for_listed_and_canceled_in_the_queue_without_a_notice() {
    let gw = start_gateway();
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    let ctx = egui::Context::default();
    let mut app = TradingApp::new(
        &ctx,
        uncached(AppConfig::for_test(|_| None, dir.path())),
        Default::default(),
        None,
    );
    log_in(&mut app, &gw, &ca_file);

    // Another terminal's order waits in the queue: its status lists it, the query fills it in.
    gw.push(Downstream::OrderStatus(queue_status(
        QUEUED_ORDER_ID,
        OrdStatus::PendingNew,
        0,
        QUEUED_TEXT,
    )));
    wait_until(&mut app, "the queued order's details", |a| {
        a.orders.find(QUEUED_ORDER_ID).is_some_and(|r| r.symbol == "600519") && a.order_queries.is_empty()
    });
    let row = app.orders.find(QUEUED_ORDER_ID).unwrap();
    assert!(row.is_queued() && row.is_open());
    assert_eq!(
        (
            row.qty,
            row.client_order_id.as_str(),
            row.release.map(|q| q.short_time())
        ),
        (300, QUEUED_CL, Some("11/5 09:29".to_string()))
    );
    // Being queued is no notice: the order list shows it with when it is sent.
    assert!(
        !app.notices
            .newest_first()
            .any(|n| matches!(n.kind, NoticeKind::Queue { .. })),
        "no notice for a queued order"
    );

    // A cancel is answered by the account-wide status; no report follows.
    app.send_cancel(QUEUED_ORDER_ID);
    wait_until(&mut app, "the cancel in the queue", |a| {
        a.orders
            .find(QUEUED_ORDER_ID)
            .is_some_and(|r| r.status == OrdStatus::Canceled)
    });
    assert!(
        app.cancel_feedback.is_none(),
        "the status of the order answers the cancel"
    );
    let row = app.orders.find(QUEUED_ORDER_ID).unwrap();
    assert!(row.cancel_sent_us.is_none() && !row.is_queued());
    // The order list shows it cancelled: no notice.
    assert!(
        !app.notices
            .newest_first()
            .any(|n| matches!(n.kind, NoticeKind::Queue { .. })),
        "no notice for a cancel in the queue"
    );
    // Nor for an amendment in the queue: the order list shows the new terms.
    gw.push(Downstream::OrderStatus(queue_status(
        902,
        OrdStatus::PendingNew,
        0,
        "queued release_at=2026-11-05T09:29:00+08:00 day=20261105 replaced",
    )));
    wait_until(&mut app, "the amended order", |a| a.orders.find(902).is_some());
    assert!(
        !app.notices
            .newest_first()
            .any(|n| matches!(n.kind, NoticeKind::Queue { .. })),
        "no notice for an amendment in the queue"
    );
    let notices = app.notices.newest_first().count();

    // Rejected when it was sent: a notice of its own, unlike a rejection by the order service.
    gw.push(Downstream::OrderStatus(queue_status(
        901,
        OrdStatus::Rejected,
        5010,
        "release: 600519 not allowed",
    )));
    wait_until(&mut app, "the release rejection", |a| {
        a.orders.find(901).is_some_and(|r| r.status == OrdStatus::Rejected)
    });
    assert_eq!(app.notices.newest_first().count(), notices + 1);
    let notice = app.notices.newest_first().next().unwrap();
    assert_eq!(
        message(texts(Lang::ZhCn), Lang::ZhCn, notice).0,
        format!("开盘送出失败：[5010] {}", describe_reject_code(5010, Lang::ZhCn))
    );
    assert_eq!(notice.detail, "release: 600519 not allowed");

    for lang in [Lang::En, Lang::ZhCn] {
        for tab in [Tab::Orders, Tab::Notices] {
            app.lang = lang;
            app.tab = tab;
            app.show_closed = true;
            let out = ctx.run(egui::RawInput::default(), |ctx| app.frame(ctx));
            assert!(!out.shapes.is_empty());
        }
    }
}

/// Texts one frame drew, each with where it was drawn, and how many update dots it drew.
fn drawn(out: &egui::FullOutput) -> (Vec<(String, egui::Rect)>, usize) {
    fn walk(shape: &egui::Shape, texts: &mut Vec<(String, egui::Rect)>, dots: &mut usize) {
        match shape {
            egui::Shape::Text(t) => texts.push((t.galley.text().to_string(), shape.visual_bounding_rect())),
            egui::Shape::Circle(c) if c.radius == 3.0 && c.fill == crate::theme::WARN => {
                *dots += 1;
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, texts, dots)),
            _ => {}
        }
    }
    let (mut texts, mut dots) = (Vec::new(), 0);
    for clipped in &out.shapes {
        walk(&clipped.shape, &mut texts, &mut dots);
    }
    (texts, dots)
}

#[test]
fn the_settings_menu_switches_the_language_and_opens_the_about_window() {
    use crate::i18n::{EN, ZH_CN};
    use crate::ui::about::{connection_table, disclaimer_points, identity_rows, AUTHOR};

    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = TradingApp::new(
        &ctx,
        uncached(AppConfig::for_test(|_| None, dir.path())),
        Default::default(),
        None,
    );
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1360.0, 860.0));
    let run = |app: &mut TradingApp, events: Vec<egui::Event>| {
        drawn(&ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ctx| app.frame(ctx),
        ))
    };
    let at =
        |texts: &[(String, egui::Rect)], text: &str| texts.iter().find(|(t, _)| t == text).map(|(_, r)| r.center());
    let has = |texts: &[(String, egui::Rect)], text: &str| at(texts, text).is_some();
    // Clicks `text` where the last frame drew it and returns what is drawn once the menus and
    // windows have faded in.
    let click = |app: &mut TradingApp, texts: &[(String, egui::Rect)], text: &str| {
        let pos = at(texts, text).unwrap_or_else(|| panic!("{text:?} is not drawn"));
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        run(app, vec![egui::Event::PointerMoved(pos)]);
        run(app, vec![button(true)]);
        run(app, vec![button(false)]);
        for _ in 0..10 {
            run(app, vec![]);
        }
        run(app, vec![])
    };

    run(&mut app, vec![]);
    let (texts, dots) = run(&mut app, vec![]);
    assert!(
        has(&texts, "Settings") && !has(&texts, "Language"),
        "only the button shows while the menu is closed"
    );
    assert_eq!(dots, 0, "no dot without a newer version");
    app.update_available = true;
    let (texts, dots) = run(&mut app, vec![]);
    assert_eq!(dots, 1, "the settings button carries the dot");

    // Settings > Language lists both languages by their own names; the menu closes on a pick.
    let (texts, dots) = click(&mut app, &texts, "Settings");
    assert!(has(&texts, "Language") && has(&texts, "About…"), "{texts:?}");
    assert_eq!(dots, 2, "the About item carries the dot too");
    let (texts, _) = click(&mut app, &texts, "Language");
    assert!(has(&texts, "简体中文") && has(&texts, "English"), "{texts:?}");
    let (texts, _) = click(&mut app, &texts, "简体中文");
    assert_eq!(app.lang, Lang::ZhCn);
    assert!(
        has(&texts, "设置") && !has(&texts, "English") && !has(&texts, "语言选择"),
        "the menu closed: {texts:?}"
    );
    // Settings built without the .env lookup save nothing.
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    let beside_exe = std::env::current_exe().unwrap().with_file_name(".env");
    assert!(!beside_exe.exists(), "nothing is written next to the test executable");

    // The language item is drawn without egui's submenu arrow, which no embedded font has.
    let (texts, _) = click(&mut app, &texts, "设置");
    assert!(
        has(&texts, "语言选择") && !texts.iter().any(|(t, _)| t.contains('⏵')),
        "{texts:?}"
    );

    // About… opens the window: the App's name centred above a table about the App, then the
    // connection table, the update and, at the bottom, the disclaimer.
    let (texts, _) = click(&mut app, &texts, "关于…");
    assert!(app.about_open);
    // The login block behind the window shows the App's name too: the window's is drawn last.
    let last = |texts: &[(String, egui::Rect)], text: &str| {
        texts
            .iter()
            .rev()
            .find(|(t, _)| t == text)
            .map(|(_, r)| *r)
            .unwrap_or_else(|| panic!("{text:?} is not drawn in {texts:?}"))
    };
    let identity = identity_rows(&ZH_CN);
    assert_eq!(identity[0].1, format!("v{}", crate::build_info::VERSION));
    let connection = connection_table(&ZH_CN, &app);
    let rows: Vec<&(&str, String)> = identity.iter().chain(&connection.rows).collect();
    // The labels of both tables share one column, and so do the values; both are in small type. The
    // rectangles are the glyphs' ink, so the first letter's side bearing moves them by a pixel.
    let (label_left, value_left) = (last(&texts, rows[0].0).left(), last(&texts, &rows[0].1).left());
    let name = last(&texts, "昆仑交易终端");
    for (label, value) in &rows {
        let (l, v) = (last(&texts, label), last(&texts, value));
        assert!(
            (l.left() - label_left).abs() < 2.0,
            "{label:?} at {l:?}, the labels at {label_left}"
        );
        assert!(
            (v.left() - value_left).abs() < 2.0,
            "{value:?} at {v:?}, the values at {value_left}"
        );
        assert!(l.right() < v.left(), "{label:?} left of {value:?}");
        assert!(l.height() < name.height(), "{label:?} is small");
    }
    // The name is centred in the window: the title is centred in the title bar, as wide as the window.
    let middle = last(&texts, "关于").center().x;
    assert!(
        (name.center().x - middle).abs() < 2.0,
        "the name centred at {}, the window at {middle}",
        name.center().x
    );
    // The connection table follows the table about the App; the update follows it, and the
    // disclaimer, its heading then its points, comes last.
    let check = last(&texts, ZH_CN.update_check);
    let heading = last(&texts, ZH_CN.about_disclaimer);
    let first = last(&texts, disclaimer_points(&ZH_CN)[0]);
    let below = |a: egui::Rect, b: egui::Rect| a.bottom() <= b.top();
    assert!(below(
        last(&texts, identity.last().unwrap().0),
        last(&texts, connection.rows[0].0)
    ));
    assert!(below(last(&texts, connection.rows.last().unwrap().0), check));
    assert!(
        below(check, heading) && below(heading, first),
        "{check:?} {heading:?} {first:?}"
    );

    app.lang = Lang::En;
    let (texts, _) = run(&mut app, vec![]);
    let identity = identity_rows(&EN);
    let connection = connection_table(&EN, &app);
    for text in [
        "About",
        "Kunlun Trading Terminal",
        EN.about_disclaimer,
        EN.disclaimer_simulation,
    ]
    .into_iter()
    .chain(
        identity
            .iter()
            .chain(&connection.rows)
            .flat_map(|(l, v)| [*l, v.as_str()]),
    ) {
        assert!(has(&texts, text), "{text:?} in {texts:?}");
    }
    app.about_open = false;
    let (texts, _) = run(&mut app, vec![]);
    assert!(!has(&texts, AUTHOR), "the window closed");
}

#[test]
fn logged_out_the_window_shows_only_the_login_block_in_its_middle() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = TradingApp::new(
        &ctx,
        uncached(AppConfig::for_test(|_| None, dir.path())),
        Default::default(),
        None,
    );
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1360.0, 860.0));
    let run = |app: &mut TradingApp| {
        drawn(&ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| app.frame(ctx),
        ))
        .0
    };
    let t = texts(Lang::En);
    // The first frame measures the block without drawing it.
    let first = run(&mut app);
    assert!(drawn_at(&first, t.app_title).is_none(), "{first:?}");
    let shown = run(&mut app);
    // No forms, tabs or chart: only the status bar and the block.
    for gone in [t.tab_orders, t.tab_notices, t.tab_log] {
        assert!(drawn_at(&shown, gone).is_none(), "{gone:?} in {shown:?}");
    }
    // The block's top (the logo above the name) and its bottom (the link to the disclaimer, under
    // the line below the card) lie as far from the middle of the room below the status bar.
    let status = drawn_at(&shown, t.status_logged_out).unwrap();
    let centred = |shown: &[(String, egui::Rect)]| {
        let name = drawn_at(shown, t.app_title).unwrap();
        let button = shown
            .iter()
            .filter(|(s, _)| s == t.login_button)
            .map(|(_, r)| *r)
            .max_by(|a, b| a.top().total_cmp(&b.top()))
            .unwrap();
        assert!(
            (name.center().x - 680.0).abs() < 1.0 && (button.center().x - 680.0).abs() < 1.0,
            "{name:?} {button:?}"
        );
        let line = drawn_at(shown, t.login_disclaimer).unwrap();
        let link = drawn_at(shown, t.login_disclaimer_link).unwrap();
        assert!(
            button.bottom() < line.top() && line.bottom() <= link.top(),
            "{button:?} {line:?} {link:?}"
        );
        assert!(
            (line.center().x - 680.0).abs() < 2.0 && (link.center().x - 680.0).abs() < 2.0,
            "{line:?} {link:?}"
        );
        let lowest = shown.iter().map(|(_, r)| r.bottom()).fold(f32::MIN, f32::max);
        assert_eq!(lowest, link.bottom(), "the link is the block's lowest line");
        let (top, bottom) = (name.top() - 66.0, link.bottom());
        let room = (status.bottom() + 860.0) / 2.0;
        assert!(
            ((top + bottom) / 2.0 - room).abs() < 10.0,
            "{top}..{bottom} around {room}"
        );
    };
    centred(&shown);
    // A rejected login adds lines to the card; the block is centred again in the next frame.
    app.login.error = Some(ClientError::LoginRejected {
        code: 2200,
        text: "login failed".into(),
    });
    run(&mut app);
    let shown = run(&mut app);
    assert!(drawn_at(&shown, "Server text: login failed").is_some(), "{shown:?}");
    centred(&shown);
    // The link under the card opens the About window, which holds the whole disclaimer.
    let link = drawn_at(&shown, t.login_disclaimer_link).unwrap().center();
    let input = |app: &mut TradingApp, event: egui::Event| {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![event],
                ..Default::default()
            },
            |ctx| app.frame(ctx),
        );
    };
    let button = |pressed| egui::Event::PointerButton {
        pos: link,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    assert!(!app.about_open);
    input(&mut app, egui::Event::PointerMoved(link));
    input(&mut app, button(true));
    input(&mut app, button(false));
    assert!(app.about_open, "the link opens the About window");
}

/// Where `text` is first drawn, if it is.
fn drawn_at(shown: &[(String, egui::Rect)], text: &str) -> Option<egui::Rect> {
    shown.iter().find(|(t, _)| t == text).map(|(_, r)| *r)
}

#[test]
fn the_install_dialog_names_the_open_orders_and_warns_in_trading_hours_while_logged_in() {
    let gw = start_gateway();
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    let ctx = egui::Context::default();
    let cfg = AppConfig::for_test(|_| None, dir.path());
    let mut app = TradingApp::new(&ctx, uncached(cfg), Default::default(), None);
    log_in(&mut app, &gw, &ca_file);
    let open = app.orders.open_count();
    assert!(open >= 1, "the snapshot's order is open");
    let orders_line =
        format!("{open} open orders stay on the server and are not canceled; log in again after the restart.");
    let warning =
        "The A-share market is in its trading hours: no order can be sent or canceled until you have logged in again.";
    let state = |s: MarketState| kunlun_client::MarketNotice {
        market: Some(Market::CnA),
        kind: kunlun_client::MarketNoticeKind::MarketState.as_u8(),
        state: s.as_u8(),
        symbol: String::new(),
        until_us: 0,
        text: String::new(),
    };
    app.install = super::InstallFlow::Confirm { at_start: false };
    app.market.on_notice(&state(MarketState::Open));
    let shown = crate::update::tests::texts(&ctx, &mut app);
    assert!(shown.contains(&orders_line), "{shown:?}");
    assert!(shown.iter().any(|t| t == warning), "{shown:?}");
    for button in ["Restart and install", "Install at next start", "Cancel"] {
        assert!(shown.iter().any(|t| t == button), "{button} in {shown:?}");
    }
    // A non-trading day: no warning; the orders are still named.
    app.market.on_notice(&state(MarketState::NonTrading));
    let shown = crate::update::tests::texts(&ctx, &mut app);
    assert!(
        shown.contains(&orders_line) && !shown.iter().any(|t| t == warning),
        "{shown:?}"
    );
    app.close_install();
    app.logout();
}

fn amt(s: &str) -> Amount {
    s.parse().unwrap()
}

/// A cash position of `qty` shares of `symbol` on the market-data day, worth `mark` (cents) each.
fn held(symbol: &str, qty: i64, mark: i64) -> PositionSnapshot {
    let value = Amount::per_unit(&px(mark)).saturating_mul_qty(qty);
    PositionSnapshot {
        market: Market::CnA,
        symbol: symbol.into(),
        trade_class: TradeClass::Cash,
        ccy: Ccy::CNY,
        trading_day: MD_DAY,
        q_open: qty,
        qty,
        lots: 1,
        cost: value,
        avg_cost: Some(px(mark)),
        avg_px: Some(px(mark)),
        mark: Some(px(mark)),
        mark_kind: MarkKind::Quote,
        mark_ts_us: MD_OPEN + 20 * MINUTE,
        mark_stale: false,
        prev_close: Some(px(mark)),
        fifo_rev: 0,
        figures: PnlAmounts {
            market_value: value,
            ..PnlAmounts::default()
        },
    }
}

/// Example 1 of the positions tab: 600519 with 2,000 shares at the open (previous close 1,700.00),
/// 1,000 bought for 1,705,000.00 and 200 sold for 342,400.00 today, priced by the server at
/// 1,708.00.
fn example_position() -> PositionSnapshot {
    let figures = PnlAmounts {
        carry: amt("16000"),
        trading: amt("3800"),
        day_pnl: amt("19800"),
        day_net: amt("19800"),
        unrealized: amt("82400"),
        market_value: amt("4782400"),
        ..PnlAmounts::default()
    };
    PositionSnapshot {
        q_open: 2_000,
        qty: 2_800,
        cost: amt("4700000"),
        prev_close: Some(px(170_000)),
        figures,
        ..held("600519", 2_800, 170_800)
    }
}

/// Example 1's fills of the day matched against each other: the 200 sold at 1,712.00 take 200 of
/// the 1,000 bought at 1,705.00, 800 bought are left.
fn example_matched() -> IntradayFigures {
    IntradayFigures {
        round_qty: 200,
        round_buy_amt: amt("341000"),
        round_sell_amt: amt("342400"),
        open_qty: 800,
        open_cost: amt("1364000"),
    }
}

/// Example 1's round, started on 2026-10-20: 100 sold at 1,690.00 on an earlier day and the 200
/// sold at 1,712.00 today, with the day's fee of 51.15 and tax of 342.40; liquidation cost
/// (511,400.00 – 393.55) ÷ 300 = 1,703.354833, 1,704.67 without the charges.
fn example_round() -> RoundCosts {
    RoundCosts {
        since_day: 20_261_020,
        lc: Some(Price::new(1_703_354_833, 6).unwrap()),
        lc_qty: 300,
        lc_amt: amt("511400"),
        lc_fee: amt("51.15"),
        lc_tax: amt("342.4"),
        ended_lc: None,
        ended_qty: 0,
    }
}

/// The buy target of 3,000,000.00 of example 2 on the market-data day, with example 1's trades.
fn example_target() -> TargetSnapshot {
    TargetSnapshot {
        market: Market::CnA,
        symbol: "600519".into(),
        ccy: Ccy::CNY,
        trading_day: MD_DAY,
        side: Some(Side::Buy),
        amount: amt("3000000"),
        rev: 1,
        set_us: MD_OPEN,
        set_session_id: SESSION_ID,
        source: TargetSource::Client,
        prev_side: None,
        prev_amount: Amount::ZERO,
        legs_day: MD_DAY,
        day_buy_qty: 1_000,
        day_buy_amt: amt("1705000"),
        day_sell_qty: 200,
        day_sell_amt: amt("342400"),
        note: String::new(),
    }
}

/// CNY cash of 1,200,000.00.
fn example_cash() -> CashSnapshot {
    CashSnapshot {
        ccy: Ccy::CNY,
        transfers: amt("1200000"),
        flows: Amount::ZERO,
        cash: amt("1200000"),
        orders: Amount::ZERO,
        margin: Amount::ZERO,
        recallable: amt("1200000"),
    }
}

/// Lets the window take events for a moment; requests sent before have reached the fake then.
fn settle(app: &mut TradingApp) {
    let until = Instant::now() + Duration::from_millis(150);
    while Instant::now() < until {
        app.drain_events();
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Sends what the positions tab has due at `at` and waits for the fake to have seen `queries`
/// positions queries in all and for their answers.
fn sync_and_wait(app: &mut TradingApp, gw: &FakeGateway, at: u64, queries: usize) {
    let _ = app.sync_positions(at);
    wait_until(app, "the positions queries", |a| {
        gw.count("query positions") == queries && !a.refresh.loading()
    });
}

#[test]
fn the_positions_tab_shows_positions_targets_and_cash_with_live_pnl() {
    let gw = start_gateway();
    gw.set(|s| {
        s.positions = vec![example_position()];
        s.intraday = vec![Some(example_matched())];
        s.rounds = vec![Some(example_round())];
        s.targets = vec![example_target()];
        s.cash = vec![example_cash()];
    });
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    let ctx = egui::Context::default();
    let mut app = TradingApp::new(
        &ctx,
        uncached(AppConfig::for_test(|_| None, dir.path())),
        Default::default(),
        None,
    );
    log_in(&mut app, &gw, &ca_file);

    // The login makes positions, targets and cash due; they go out together and are waited for
    // until they time out.
    let asked = now_us();
    let wait = app.sync_positions(asked).expect("a query in flight wakes the window");
    assert!(wait <= Duration::from_micros(QUERY_TIMEOUT_US), "{wait:?}");
    assert!(app.refresh.loading());
    wait_until(&mut app, "positions, targets and cash", |a| {
        !a.refresh.loading()
            && a.positions.snapshots.len() == 1
            && a.positions.targets.len() == 1
            && a.positions.cash.len() == 1
    });
    for q in ["query positions", "query targets", "query cash", "query pnl"] {
        assert_eq!(gw.count(q), 1, "{q}");
    }
    assert_eq!(app.positions.failure(), None);
    // The positions are asked for with their matched fills, rounds and drawdowns (kind 5,
    // argument 3), the account's PnL with its drawdown windows (kind 6, argument 1).
    assert_eq!(
        (gw.positions_kinds(), gw.pnl_kinds()),
        (vec![QueryKind::PositionsDrawdown], vec![QueryKind::AccountPnlDrawdown])
    );
    assert_eq!(
        (app.positions.intraday.clone(), app.positions.rounds.clone()),
        (vec![Some(example_matched())], vec![Some(example_round())])
    );
    assert_eq!(
        app.positions.drawdowns,
        [DrawdownTrack::default()],
        "a position not measured yet"
    );
    // The answer's 1dEC: the 1,000 shares bought at 1,705.00 today, kept for the chart.
    assert_eq!(
        app.day_costs.line("600519", MD_OPEN as u64).map(|l| l.label.as_str()),
        Some("1dEC 10@1705.00")
    );

    // The position's symbol is subscribed; its value is the latest price of the row.
    wait_until(&mut app, "the position's value", |a| {
        a.live.get(Market::CnA, "600519").is_some()
    });
    assert_eq!(gw.market_requests(), ["sub 600519"]);
    // Example 1 at 1,710.00: value 4,788,000.00, day PnL 25,400.00; equity 5,988,000.00.
    gw.push(md_value("600519", &md_bar(20, 171_000, false)));
    wait_until(&mut app, "1710.00", |a| {
        a.live
            .get(Market::CnA, "600519")
            .is_some_and(|p| p.close == px(171_000))
    });
    let now = now_us();
    let all = app.positions.rows(&app.live, now, app.last_disconnect_us);
    let table = held_rows(&all);
    assert_eq!((table.len(), plan_rows(&all, None).len()), (1, 1));
    let row = table[0];
    assert_eq!(
        (row.live.source, row.live.price, row.live.stale),
        (PriceSource::Live, Some(px(171_000)), false)
    );
    assert_eq!(
        (
            row.live.market_value,
            row.live.carry,
            row.live.trading,
            row.live.day_pnl,
            row.live.unrealized
        ),
        (amt("4788000"), amt("20000"), amt("5400"), amt("25400"), amt("88000"))
    );
    let sums = app.positions.totals(&all);
    assert_eq!(
        sums,
        totals_with(cny_cash(&app.positions.cash), AccountWindow::Unknown, &all),
        "no account window answered"
    );
    let zh = texts(Lang::ZhCn);
    let summary: Vec<String> = summary_cells(zh, &sums)
        .into_iter()
        .map(|c| format!("{} {}", c.label, c.value))
        .collect();
    // The 2,000 of the open made 2,000 × (1,710 − 1,700) = 20,000.00 today; of the day's fills
    // the 200 sold at 1,712.00 took 200 of the 1,000 bought at 1,705.00 (1,400.00 realized) and
    // the 800 bought left made 4,000.00: 5,400.00 traded, 25,400.00 for the day, and
    // 62,600.00 + 25,400.00 = 88,000.00, the unrealized PnL at 1,710.00. The account's PnL answer
    // brought no window: its max drawdown and recovery factor are not known.
    assert_eq!(
        summary,
        [
            "资金 1,200,000.00",
            "总市值 4,788,000.00",
            "持仓占比 79.96%",
            "总资产 5,988,000.00",
            "至昨未实现 62,600.00",
            "至昨已实现 0.00",
            "基准损益 20,000.00",
            "今日未实现 4,000.00",
            "今日已实现 1,400.00",
            "费税 0.00",
            "交易损益 5,400.00",
            "今日盈亏 25,400.00",
            "至今盈亏 88,000.00",
            "% 7.33%",
            "最大回撤 —",
            "恢复因子 —",
        ]
    );
    assert_eq!(weights(&table), [Some(100)]);
    // The tab shows the mark alone; the hover has the bar's date and time, nothing else.
    let at = date_minute((MD_OPEN + 20 * MINUTE) as u64, &app.cfg.tz);
    assert_eq!(at, "2026/11/02 09:50");
    assert_eq!(last_price_text(row), "1710.00");
    assert_eq!(last_hover(row, &app.cfg.tz), at);
    // The target dialog and the order windows keep the time after the price.
    assert_eq!(
        last_text(zh, row, now),
        format!("1710.00 {}·", bar_time_label(MD_OPEN + 20 * MINUTE, now))
    );

    // Example 2: 18 lots at 1,710.00, 45.42% done; the day's sell order of the snapshot works on
    // the other side and changes neither.
    let (same, opposite) = same_and_opposite(
        both_sides(
            app.orders.rows(false),
            "600519",
            now,
            app.last_disconnect_us,
            row.live.price,
        ),
        Side::Buy,
    );
    let view = TargetView::of(row.target.as_ref().unwrap(), row.live.price, same, opposite, MD_DAY).unwrap();
    assert_eq!(
        (
            view.figures.lots,
            view.figures.traded,
            view.figures.done_text(),
            view.figures.gap
        ),
        (Some(18), amt("1362600"), "45%".to_string(), amt("1637400"))
    );
    assert_eq!(
        done_hover(zh, Lang::ZhCn, &view),
        "在途 买入 —\n含在途 45.42%\n差额（扣在途） 1,637,400.00 / 10 手\n反向在途 卖出 2 手 337,600.00"
    );
    // T+1: of 2,800 shares, 2,000 were held at the open, 200 of them sold today (the targets
    // answer) and 200 more wait in the sell order: 1,600 may be sold.
    assert!(row.actions_enabled() && app.positions.targets_known());
    let sold = app.positions.sold_today(Market::CnA, "600519");
    assert_eq!(
        (sold, sell_cap(row.qty(), row.q_open(), sold, opposite.shares)),
        (Some(200), 1_600)
    );

    // The positions tab draws in both languages: the title counting the position, the summary
    // table, the weight; the target columns and ＋目标 are on the plan tab, which has no summary.
    for (lang, title, plan) in [
        (Lang::ZhCn, "持仓 (1)", "计划 (1)"),
        (Lang::En, "Positions (1)", "Plan (1)"),
    ] {
        app.lang = lang;
        app.tab = Tab::Positions;
        let shown = settled_frame(&ctx, &mut app);
        let has = |text: &str| shown.iter().any(|(t, _)| t == text);
        assert!(has(title) && has(plan), "{shown:?}");
        for cell in summary_cells(texts(lang), &sums) {
            assert!(
                has(cell.label) && has(&cell.value),
                "{} {} in {shown:?}",
                cell.label,
                cell.value
            );
        }
        assert!(has("100%") && has("1710.00") && has("28"), "{shown:?}");
        let t = texts(lang);
        // The drawdown's names head the summary's last two figures and the table's last two
        // columns.
        for label in [t.pos_col_mdd, t.pos_col_recovery] {
            assert_eq!(
                shown.iter().filter(|(s, _)| s == label).count(),
                2,
                "{label:?} in {shown:?}"
            );
        }
        // No refresh button: the schedule asks by itself.
        for gone in [
            "45%",
            t.pos_add_target,
            t.pos_col_target_amount,
            t.pos_col_done,
            "显示已平持仓",
            "Show closed positions",
            "刷新",
            "Refresh",
        ] {
            assert!(!has(gone), "{gone:?} in {shown:?}");
        }
        // Headers are centred in their columns, numbers right-aligned under them, of the table and
        // of the summary alike. The mark and the equity are narrower than their figures, so their
        // headers end left of them.
        for (header, value) in [
            (t.pos_col_weight, "100%"),
            (t.pos_col_avg_cost, "1708.00"),
            (t.pos_col_liq_cost, "1703.35"),
            (t.pos_col_unrealized_prior, "62,600.00"),
            (t.pos_day_pnl, "20,000.00"),
            (t.pos_col_trading, "5,400.00"),
            (t.pos_col_position_pnl, "88,000.00"),
        ] {
            assert_numbers(&shown, header, &[value]);
        }
        for (header, value) in [(t.pos_col_last, "1710.00"), (t.pos_equity, "5,988,000.00")] {
            let h = assert_numbers(&shown, header, &[value]);
            assert!(
                h.right() < drawn_rect(&shown, value).right() - 3.0,
                "{header:?} is centred, not right-aligned"
            );
        }
        // The plan tab: no summary, the table with the target of 600519 priced at the previous
        // close, then ＋目标 right below its last row; no refresh button, no "today" in the headers.
        app.tab = Tab::Plan;
        let shown = settled_frame(&ctx, &mut app);
        let has = |text: &str| shown.iter().any(|(t, _)| t == text);
        assert!(
            has(plan) && has("45%") && has(t.pos_add_target) && has("3,000,000.00") && has("28"),
            "{shown:?}"
        );
        assert!(
            !has("100%") && !has(t.pos_col_weight) && !has("刷新") && !has("Refresh"),
            "{shown:?}"
        );
        for cell in summary_cells(texts(lang), &sums) {
            assert!(
                !has(cell.label) || cell.label == t.pos_cash,
                "{} in {shown:?}",
                cell.label
            );
        }
        assert!(
            !has("5,988,000.00") && !has(t.pos_col_mdd) && !has(t.pos_col_recovery) && !has(t.pos_col_last),
            "{shown:?}"
        );
        assert!(
            has(t.pos_col_traded) && has(t.pos_col_traded_qty) && !has("今日成交金额") && !has("Traded today"),
            "{shown:?}"
        );
        // A server without risk control: the tab says so and has no risk columns.
        assert!(
            has(t.risk_not_served) && !has(t.risk_col_range) && !has(t.risk_group),
            "{shown:?}"
        );
        let add_top = drawn_rect(&shown, t.pos_add_target).top();
        let last_row_bottom = shown
            .iter()
            .filter(|(text, _)| text == "3,000,000.00")
            .map(|(_, r)| r.bottom())
            .fold(f32::MIN, f32::max);
        assert!(add_top > last_row_bottom, "＋目标 is below the table's last row");
        assert_numbers(&shown, t.pos_col_target_amount, &["3,000,000.00"]);
        assert_numbers(&shown, t.plan_col_prev_close, &["1700.00"]);
        // The orders tab: the same headers over its numbers, and over its texts that start at the
        // left of their column.
        app.tab = Tab::Orders;
        let shown = settled_frame(&ctx, &mut app);
        assert_numbers(&shown, t.col_price, &["1688.00"]);
        assert_numbers(&shown, t.col_qty, &["0/2"]);
        assert_texts(&shown, t.col_client_order_id, &[SNAPSHOT_CL]);
        // Side and market are centred under their headers.
        assert_centred(
            &shown,
            (t.col_client_order_id, SNAPSHOT_CL),
            t.col_side,
            Side::Sell.describe(lang),
        );
        assert_centred(
            &shown,
            (t.col_client_order_id, SNAPSHOT_CL),
            t.col_market,
            Market::CnA.describe(lang),
        );
        // Above the table: side, symbol and market (all at first), the keyword and 已结束; no
        // refresh button, the list is asked for by itself.
        let has = |text: &str| shown.iter().any(|(s, _)| s == text);
        let keyword = format!("{}{}", t.orders_keyword, t.colon);
        assert!(
            has(t.filter_all) && has(&keyword) && has(t.orders_show_closed) && !has("刷新") && !has("Refresh"),
            "{shown:?}"
        );
        for label in [t.col_side, t.col_instrument, t.col_market, keyword.as_str()] {
            assert!(
                drawn_rect(&shown, label).bottom() <= drawn_rect(&shown, t.col_status).top(),
                "{label:?} is above the table"
            );
        }
        // The filters narrow the list; one that leaves no order says so.
        assert_eq!(app.orders.rows_by_time(false).len(), 1, "the snapshot's order alone");
        let all = OrderFilter::default;
        for (filter, listed) in [
            (
                OrderFilter {
                    side: Some(Side::Buy),
                    ..all()
                },
                false,
            ),
            (
                OrderFilter {
                    side: Some(Side::Sell),
                    ..all()
                },
                true,
            ),
            (
                OrderFilter {
                    market: Some(Market::Fx),
                    ..all()
                },
                false,
            ),
            (
                OrderFilter {
                    symbol: Some("600519".into()),
                    market: Some(Market::CnA),
                    ..all()
                },
                true,
            ),
            (
                OrderFilter {
                    symbol: Some("000001".into()),
                    ..all()
                },
                false,
            ),
            (
                OrderFilter {
                    keyword: SNAPSHOT_CL.to_lowercase(),
                    ..all()
                },
                true,
            ),
            (
                OrderFilter {
                    keyword: format!("{} 1688", Side::Sell.describe(lang)),
                    ..all()
                },
                true,
            ),
            (
                OrderFilter {
                    keyword: "1689".into(),
                    ..all()
                },
                false,
            ),
        ] {
            app.order_filter = filter.clone();
            let shown = settled_frame(&ctx, &mut app);
            let has = |text: &str| shown.iter().any(|(s, _)| s == text);
            assert_eq!(
                (has(SNAPSHOT_CL), has(t.orders_no_match)),
                (listed, !listed),
                "{filter:?}: {shown:?}"
            );
        }
        app.order_filter = all();
    }

    // A target change goes out as a `TargetSet` and is answered with the target's row.
    let id = app
        .session()
        .unwrap()
        .submit_target(TargetRequest::set(Market::CnA, "600519", Side::Buy, 300_000_000, 1))
        .unwrap();
    assert!(id > 0);
    wait_until(&mut app, "the target change", |_| {
        gw.count("target set 600519 buy 300000000 base_rev=1") == 1
    });
    // A server that does not know target changes: the tab says it serves no targets.
    assert!(app.positions.targets_served());
    gw.push(Downstream::Reject(Reject::new(
        RejectCode::UnsupportedMessage,
        MsgType::TargetSet,
        0,
        "unknown message type",
    )));
    wait_until(&mut app, "the refused target change", |a| !a.positions.targets_served());
    let notice = app.notices.newest_first().next().unwrap();
    assert_eq!(
        message(zh, Lang::ZhCn, notice).0,
        format!("请求被拒绝 / 目标：[4004] {}", describe_reject_code(4004, Lang::ZhCn))
    );
    app.lang = Lang::ZhCn;
    app.tab = Tab::Plan;
    let shown = settled_frame(&ctx, &mut app);
    assert!(
        shown.iter().any(|(t, _)| t == zh.pos_targets_off),
        "the plan tab says so: {shown:?}"
    );
    app.tab = Tab::Positions;
    let shown = settled_frame(&ctx, &mut app);
    assert!(
        !shown.iter().any(|(t, _)| t == zh.pos_targets_off),
        "the positions tab does not: {shown:?}"
    );

    // Logging out empties the tab; the latest price stays for the next login, carried over and so
    // not live.
    app.logout();
    assert_eq!(app.positions, PositionsState::default());
    let kept = app
        .live
        .get(Market::CnA, "600519")
        .copied()
        .expect("the latest price is kept");
    assert!(kept.carried && kept.interrupted(app.last_disconnect_us));
}

#[test]
fn the_tabs_top_edge_is_dragged_to_make_them_taller_or_lower() {
    let mut r = rig(example_account);
    let (app, ctx) = (&mut r.app, &r.ctx);
    let tab = texts(app.lang).tab_orders;
    let titled = format!("{tab} (");
    let tab_top = |shown: &[(String, egui::Rect)]| {
        shown
            .iter()
            .find(|(t, _)| t == tab || t.starts_with(&titled))
            .map(|(_, r)| r.top())
            .expect("the orders tab")
    };
    let button = |pos: egui::Pos2, pressed: bool| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let drag = |app: &mut TradingApp, from: egui::Pos2, dy: f32| {
        let to = from + egui::vec2(0.0, dy);
        run_frame(ctx, app, vec![egui::Event::PointerMoved(from)]);
        run_frame(ctx, app, vec![button(from, true)]);
        run_frame(
            ctx,
            app,
            vec![egui::Event::PointerMoved(from + egui::vec2(0.0, dy / 2.0))],
        );
        run_frame(ctx, app, vec![egui::Event::PointerMoved(to)]);
        run_frame(ctx, app, vec![button(to, false)]);
        settled_frame(ctx, app)
    };
    // 250 tall at first: their edge lies 250 above the bottom of the 1,200 high screen.
    let before = tab_top(&settled_frame(ctx, app));
    let edge = |height: f32| egui::pos2(2_000.0, 1_200.0 - height);
    assert_eq!(app.tabs_height, TABS_HEIGHT);

    // Dragged 100 up: 350 tall, the tab bar 100 higher; then 50 down: 300.
    let shown = drag(app, edge(TABS_HEIGHT), -100.0);
    assert_eq!(app.tabs_height, TABS_HEIGHT + 100.0);
    assert!(
        (tab_top(&shown) - (before - 100.0)).abs() < 1.0,
        "{} then {}",
        before,
        tab_top(&shown)
    );
    drag(app, edge(350.0), 50.0);
    assert_eq!(app.tabs_height, 300.0);
    // A point beside the edge, inside the tabs, drags nothing.
    drag(app, edge(300.0) + egui::vec2(0.0, 40.0), -100.0);
    assert_eq!(app.tabs_height, 300.0);

    // Never lower than their least, never so tall that the chart loses its room.
    drag(app, edge(300.0), 290.0);
    assert_eq!(app.tabs_height, TABS_MIN_HEIGHT);
    let shown = drag(app, edge(TABS_MIN_HEIGHT), -1_050.0);
    let tallest = app.tabs_height;
    assert!(tallest > 900.0 && tallest <= 1_200.0 - CHART_MIN_HEIGHT, "{tallest}");
    assert!(tab_top(&shown) >= CHART_MIN_HEIGHT, "{shown:?}");
    // Set by the app (as the tests do), the height is drawn as set.
    app.tabs_height = 360.0;
    assert!((tab_top(&settled_frame(ctx, app)) - (before - 110.0)).abs() < 1.0);
}

#[test]
fn a_position_symbol_stays_subscribed_when_the_order_form_moves_on() {
    let gw = start_gateway();
    gw.set(|s| s.positions = vec![example_position()]);
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    let ctx = egui::Context::default();
    let mut app = TradingApp::new(
        &ctx,
        uncached(AppConfig::for_test(|_| None, dir.path())),
        Default::default(),
        None,
    );
    log_in(&mut app, &gw, &ca_file);
    sync_and_wait(&mut app, &gw, now_us(), 1);
    wait_until(&mut app, "the position's subscription", |_| {
        gw.market_requests() == ["sub 600519"]
    });

    // The form takes the position's symbol: it is asked for again, which brings its value to the
    // price line.
    follow_symbol(&mut app, "600519");
    wait_until(&mut app, "the form's value", |a| {
        a.market.latest().is_some_and(|d| d.symbol == "600519")
    });
    // The form moves on: the position's symbol stays; the form's previous symbol goes unless a
    // position holds it, and the unsubscribe goes first.
    follow_symbol(&mut app, "000002");
    follow_symbol(&mut app, "000001");
    wait_until(&mut app, "the form's subscriptions", |_| {
        gw.market_requests().len() == 5
    });
    assert_eq!(
        gw.market_requests(),
        ["sub 600519", "sub 600519", "sub 000002", "unsub 000002", "sub 000001"]
    );
    assert!(app.subs.is_sent("600519") && app.subs.is_sent("000001") && !app.subs.is_sent("000002"));
    // Values of the position's symbol keep coming.
    gw.push(md_value("600519", &md_bar(25, 172_000, false)));
    wait_until(&mut app, "the position's next value", |a| {
        a.live
            .get(Market::CnA, "600519")
            .is_some_and(|p| p.close == px(172_000))
    });

    // The position is closed: the answer of the next regular refresh drops it and its symbol is
    // unsubscribed; the form's symbol stays.
    gw.set(|s| s.positions.clear());
    sync_and_wait(&mut app, &gw, now_us() + REFRESH_PERIOD_US, 2);
    wait_until(&mut app, "the closed position's unsubscribe", |_| {
        gw.market_requests().len() == 6
    });
    assert_eq!(gw.market_requests()[5], "unsub 600519");
    assert!(app.subs.is_sent("000001") && !app.subs.is_sent("600519"));
    // Its last price stays for the rest of the day.
    assert!(app.live.get(Market::CnA, "600519").is_some());
}

#[test]
fn a_symbol_over_the_subscription_limit_shows_the_server_price() {
    let gw = start_gateway();
    gw.set(|s| {
        s.positions = vec![
            example_position(),
            held("000001", 10_000, 1_000),
            held("000002", 10_000, 900),
        ];
        s.sub_limit = 2;
    });
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    let ctx = egui::Context::default();
    let mut app = TradingApp::new(
        &ctx,
        uncached(AppConfig::for_test(|_| None, dir.path())),
        Default::default(),
        None,
    );
    log_in(&mut app, &gw, &ca_file);
    sync_and_wait(&mut app, &gw, now_us(), 1);

    // The gateway keeps two; the third is refused for the limit and leaves the desired set.
    wait_until(&mut app, "the refusal", |_| gw.market_requests().len() == 2);
    assert_eq!(gw.market_requests(), ["sub 000001,000002,600519", "unsub 600519"]);
    assert!(app.subs.is_refused("600519") && app.subs.over_limit("600519"));
    let now = now_us();
    let table = rows(
        &app.positions.snapshots,
        &app.positions.targets,
        &app.live,
        now,
        app.last_disconnect_us,
    );
    let row = table.iter().find(|r| r.symbol == "600519").unwrap();
    assert_eq!(
        (row.live.source, last_text(texts(Lang::ZhCn), row, now)),
        (PriceSource::Server, "1708.00 S".to_string())
    );
    // The tab shows the server's mark alone; the hover has its time.
    assert_eq!(last_price_text(row), "1708.00");
    assert_eq!(
        last_hover(row, &app.cfg.tz),
        date_minute((MD_OPEN + 20 * MINUTE) as u64, &app.cfg.tz)
    );

    // The answer of the next regular refresh does not ask for it again.
    sync_and_wait(&mut app, &gw, now_us() + REFRESH_PERIOD_US, 2);
    settle(&mut app);
    assert_eq!(gw.market_requests().len(), 2);

    // A reconnect forgets the refusal: the SDK subscribes its set again, the window asks for the
    // refused symbol once more, and the gateway refuses it again.
    gw.drop_connections();
    wait_until(&mut app, "the reconnect", |_| gw.market_requests().len() == 5);
    assert_eq!(
        gw.market_requests()[2..],
        ["replace 000001,000002", "sub 600519", "unsub 600519"]
    );
    assert!(app.subs.is_refused("600519"));
}

/// A fill of `qty` shares of 600519 at `price` (in cents) with ExecID `F20261102{seq}` and
/// MsgSeqNum `seq`, `min` minutes after 09:30 Shanghai time on the fake's market-data day (the
/// clock's minutes, the midday break included), and its raw FIX.
fn cna_fill(seq: u64, side: Side, qty: u64, price: i64, min: i64) -> (FixReport, Bytes) {
    let mut er = fix_report(
        ORDER_ID,
        ORDER_CL,
        None,
        ExecType::Trade,
        OrdStatus::PartiallyFilled,
        seq,
    );
    er.exec_id = format!("F20261102{seq:010}");
    (er.market, er.exchange, er.symbol, er.side) = (
        Market::CnA,
        Some(kunlun_common::market::Exchange::Sse),
        "600519".into(),
        side,
    );
    (
        er.order_qty,
        er.price,
        er.last_qty,
        er.last_px,
        er.cum_qty,
        er.leaves_qty,
        er.avg_px,
    ) = (
        1_000,
        Some(px(price)),
        qty,
        Some(px(price)),
        qty,
        1_000 - qty,
        Some(px(price)),
    );
    er.transact_time_us = MD_OPEN + min * MINUTE;
    let fix = Bytes::from(encode_exec_report(
        &er,
        &Header::for_market(Market::CnA, "KUNLUN-ORD", seq, false, er.transact_time_us),
    ));
    (er, fix)
}

#[test]
fn the_charts_fills_come_from_the_reports_and_the_days_earlier_ones_after_the_login() {
    let gw = start_gateway();
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    // The day's earlier reports: a buy filled at 09:47 and a report that is no fill.
    let (_, earlier) = cna_fill(600, Side::Buy, 300, 145_500, 17);
    let not_a_fill = fix(ORDER_ID, ORDER_CL, None, ExecType::New, OrdStatus::New, 601);
    gw.set(|s| {
        s.replies = vec![
            ReplyRecord {
                reply_seq: 600,
                ts_us: 0,
                fix: earlier,
            },
            ReplyRecord {
                reply_seq: 601,
                ts_us: 0,
                fix: not_a_fill,
            },
        ]
    });
    let ctx = egui::Context::default();
    let mut app = TradingApp::new(
        &ctx,
        uncached(AppConfig::for_test(|_| None, dir.path())),
        Default::default(),
        None,
    );
    log_in(&mut app, &gw, &ca_file);
    wait_until(&mut app, "the day's fills", |a| a.fills.len() == 1);
    assert_eq!(gw.count("query replies 0"), 1, "read once after the login");
    let mark = |a: &TradingApp, k: usize| {
        a.fills
            .of("600519")
            .get(k)
            .map(|m| (m.side, m.price, m.qty, m.bar_end_us))
    };
    assert_eq!(
        mark(&app, 0),
        Some((Side::Buy, px(145_500), 300, MD_OPEN + 20 * MINUTE)),
        "09:47, on the 09:50 bar"
    );

    // A sell filled now, and its report again: one mark.
    let (_, now) = cna_fill(700, Side::Sell, 100, 146_050, 271);
    let report = || {
        Downstream::ExecReport(ExecReport {
            reply_seq: 700,
            full_account: ACCOUNT.parse().unwrap(),
            fix: now.clone(),
        })
    };
    gw.push(report());
    wait_until(&mut app, "the fill", |a| a.fills.len() == 2);
    gw.push(report());
    wait_until(&mut app, "the report again", |a| {
        a.reports.page(&Default::default(), 0).matching == 2
    });
    assert_eq!(app.fills.len(), 2);
    assert_eq!(
        mark(&app, 1),
        Some((Side::Sell, px(146_050), 100, MD_OPEN + 275 * MINUTE)),
        "14:01, on the 14:05 bar"
    );

    // A reconnect reads the day no more (the SDK's backfill brings what was missed).
    gw.drop_connections();
    wait_until(&mut app, "the backfill", |_| gw.count("query replies 700") == 1);
    settle(&mut app);
    assert_eq!((gw.count("query replies 0"), app.fills.len()), (1, 2));

    // Logging out forgets them; the next login reads the day again.
    app.logout();
    assert_eq!(app.fills.len(), 0);
    log_in(&mut app, &gw, &ca_file);
    wait_until(&mut app, "the day's fills again", |a| a.fills.len() == 1);
    assert_eq!(gw.count("query replies 0"), 2);
}

#[test]
fn positions_are_asked_for_again_after_fills_and_every_minute() {
    let gw = start_gateway();
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    let ctx = egui::Context::default();
    let mut app = TradingApp::new(
        &ctx,
        uncached(AppConfig::for_test(|_| None, dir.path())),
        Default::default(),
        None,
    );
    assert_eq!(app.sync_positions(now_us()), None, "nothing is due before the login");
    log_in(&mut app, &gw, &ca_file);
    sync_and_wait(&mut app, &gw, now_us(), 1);
    assert_eq!(gw.count("query orders"), 1, "the login's");

    // A fill: asked for 1.5 s and 5 s after it.
    let before = now_us();
    let mut er = fix_report(ORDER_ID, ORDER_CL, None, ExecType::Trade, OrdStatus::Filled, 700);
    (er.last_qty, er.last_px, er.cum_qty, er.leaves_qty, er.avg_px) = (1_000, er.price, 1_000, 0, er.price);
    let fix = Bytes::from(encode_exec_report(
        &er,
        &Header::for_market(Market::Fx, "KUNLUN-ORD", 700, false, T0),
    ));
    gw.push(Downstream::ExecReport(ExecReport {
        reply_seq: 700,
        full_account: ACCOUNT.parse().unwrap(),
        fix,
    }));
    wait_until(&mut app, "the fill", |a| {
        a.reports.page(&Default::default(), 0).matching == 1
    });
    let after = now_us();
    let _ = app.sync_positions(before + TRADE_FIRST_US - 1);
    settle(&mut app);
    assert_eq!(gw.count("query positions"), 1, "not before 1.5 s");
    sync_and_wait(&mut app, &gw, after + TRADE_FIRST_US, 2);
    sync_and_wait(&mut app, &gw, after + TRADE_SECOND_US, 3);
    for q in ["query targets", "query cash", "query pnl"] {
        assert_eq!(gw.count(q), 3, "{q}");
    }

    // Every 60 s the three go out with `Query Orders`. A positions query unanswered for 15 s is
    // dropped and named on the tab.
    gw.set(|s| s.hold_positions = true);
    let asked = now_us() + REFRESH_PERIOD_US;
    let _ = app.sync_positions(asked);
    wait_until(&mut app, "targets, cash and the account's PnL", |a| {
        gw.count("query positions") == 4
            && !a.refresh.in_flight(RefreshKind::Targets)
            && !a.refresh.in_flight(RefreshKind::Cash)
            && !a.refresh.in_flight(RefreshKind::Pnl)
    });
    assert!(app.refresh.in_flight(RefreshKind::Positions));
    assert_eq!(
        app.sync_positions(asked + QUERY_TIMEOUT_US - 1),
        Some(Duration::from_micros(1))
    );
    assert_eq!(app.positions.failure(), None);
    let _ = app.sync_positions(asked + QUERY_TIMEOUT_US);
    assert!(!app.refresh.loading());
    assert_eq!(app.positions.failure(), Some(QueryFailure::TimedOut));
    assert_eq!(
        failure_text(texts(Lang::ZhCn), app.positions.failure().unwrap()),
        "持仓查询超时"
    );
    wait_until(&mut app, "the regular orders query", |_| gw.count("query orders") == 2);
    gw.set(|s| s.hold_positions = false);
    // The next regular refresh asks again; a failed answer keeps the data and names the status.
    gw.set(|s| s.status = [6003, 0, 0]);
    sync_and_wait(&mut app, &gw, asked + REFRESH_PERIOD_US, 5);
    assert_eq!(app.positions.failure(), Some(QueryFailure::Status(6003)));
    assert_eq!(
        failure_text(texts(Lang::ZhCn), app.positions.failure().unwrap()),
        "仓位服务暂不可用 (6003 downstream_unavailable)"
    );
    wait_until(&mut app, "the regular orders query", |_| gw.count("query orders") == 3);
    gw.set(|s| s.status = [0; 3]);

    // The one after that clears the failure; this time `Query Orders` stays unanswered.
    gw.set(|s| s.hold_orders = true);
    let tick = asked + 2 * REFRESH_PERIOD_US;
    sync_and_wait(&mut app, &gw, tick, 6);
    assert_eq!(app.positions.failure(), None);
    wait_until(&mut app, "the regular orders query", |_| gw.count("query orders") == 4);
    // Opening a window asks again only once the query in flight is 15 s old.
    app.refresh_orders_if_idle(tick + QUERY_TIMEOUT_US - 1);
    settle(&mut app);
    assert_eq!(gw.count("query orders"), 4);
    app.refresh_orders_if_idle(tick + QUERY_TIMEOUT_US);
    wait_until(&mut app, "the orders query after 15 s", |_| {
        gw.count("query orders") == 5
    });
    app.refresh_orders_if_idle(tick + 55_000_000);
    wait_until(&mut app, "another orders query", |_| gw.count("query orders") == 6);
    // The next regular refresh finds that one in flight for 5 s and does not send it again.
    sync_and_wait(&mut app, &gw, tick + REFRESH_PERIOD_US, 7);
    settle(&mut app);
    assert_eq!(gw.count("query orders"), 6);
    // Answered again, the regular refresh after that sends it.
    gw.set(|s| s.hold_orders = false);
    sync_and_wait(&mut app, &gw, tick + 2 * REFRESH_PERIOD_US, 8);
    wait_until(&mut app, "the answered orders query", |a| {
        gw.count("query orders") == 7 && a.orders_query.is_none()
    });
    assert_eq!(app.orders_query_sent_us, None);
    assert_eq!(
        (gw.count("query targets"), gw.count("query cash"), gw.count("query pnl")),
        (8, 8, 8)
    );
    assert_eq!(gw.pnl_kinds(), [QueryKind::AccountPnlDrawdown; 8]);
}

/// The window logged in at a fake that `setup` prepared, the positions tab's first answers in.
/// The window drops before the fake.
struct Rig {
    app: TradingApp,
    ctx: egui::Context,
    _dir: tempfile::TempDir,
    gw: FakeGateway,
}

fn rig(setup: impl FnOnce(&mut FakeServer)) -> Rig {
    let gw = start_gateway();
    gw.set(setup);
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    let ctx = egui::Context::default();
    let mut app = TradingApp::new(
        &ctx,
        uncached(AppConfig::for_test(|_| None, dir.path())),
        Default::default(),
        None,
    );
    log_in(&mut app, &gw, &ca_file);
    sync_and_wait(&mut app, &gw, now_us(), 1);
    app.lang = Lang::ZhCn;
    Rig {
        app,
        ctx,
        _dir: dir,
        gw,
    }
}

/// Examples 1 and 2 with CNY cash of 1,200,000.00.
fn example_account(s: &mut FakeServer) {
    s.positions = vec![example_position()];
    s.targets = vec![example_target()];
    s.cash = vec![example_cash()];
}

/// Waits for the first value the subscription of `symbol` brings, then makes `close` (cents) its
/// latest price.
fn set_price(app: &mut TradingApp, gw: &FakeGateway, symbol: &str, close: i64) {
    wait_until(app, "the symbol's first value", |a| {
        a.live.get(Market::CnA, symbol).is_some()
    });
    gw.push(md_value(symbol, &md_bar(20, close, false)));
    wait_until(app, "the latest price", |a| {
        a.live.get(Market::CnA, symbol).is_some_and(|p| p.close == px(close))
    });
}

/// An A-share order of another terminal among the day's orders (`PendingNew`: waiting in the
/// off-hours queue).
fn other_order(order_id: u64, symbol: &str, side: Side, qty: u64, cents: i64, ord_status: OrdStatus) -> OrderSnapshot {
    OrderSnapshot {
        order_id,
        client_order_id: format!("Nrcrr9idbTo{order_id}"),
        market: Market::CnA,
        symbol: symbol.into(),
        side,
        ord_type: OrdType::Limit,
        tif: TimeInForce::Day,
        price: px(cents),
        qty,
        cum_qty: 0,
        leaves_qty: qty,
        ord_status,
        updated_us: 1,
        avg_px: None,
    }
}

/// Runs `app` on a large screen with `events` and returns the texts drawn with where.
fn run_frame(ctx: &egui::Context, app: &mut TradingApp, events: Vec<egui::Event>) -> Vec<(String, egui::Rect)> {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(3200.0, 1200.0));
    drawn(&ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        },
        |ctx| app.frame(ctx),
    ))
    .0
}

/// The texts drawn with where, once the tables have settled their column widths.
fn settled_frame(ctx: &egui::Context, app: &mut TradingApp) -> Vec<(String, egui::Rect)> {
    for _ in 0..3 {
        run_frame(ctx, app, vec![]);
    }
    run_frame(ctx, app, vec![])
}

/// Where `text` is first drawn.
fn drawn_rect(shown: &[(String, egui::Rect)], text: &str) -> egui::Rect {
    shown
        .iter()
        .find(|(t, _)| t == text)
        .map(|(_, r)| *r)
        .unwrap_or_else(|| panic!("{text:?} is not drawn: {shown:?}"))
}

/// The column of `values`: the rect of `header` drawn nearest above them over their span, and the
/// left and right edges of the column, which its widest cell fills.
fn column(shown: &[(String, egui::Rect)], header: &str, values: &[&str]) -> (egui::Rect, Vec<egui::Rect>, f32, f32) {
    let cells: Vec<egui::Rect> = values.iter().map(|v| drawn_rect(shown, v)).collect();
    let left = cells.iter().map(|r| r.left()).fold(f32::INFINITY, f32::min);
    let right = cells.iter().map(|r| r.right()).fold(f32::NEG_INFINITY, f32::max);
    let top = cells.iter().map(|r| r.top()).fold(f32::INFINITY, f32::min);
    let h = shown
        .iter()
        .filter(|(t, r)| t == header && r.bottom() <= top && r.right() >= left && r.left() <= right)
        .map(|(_, r)| *r)
        .max_by(|a, b| a.top().total_cmp(&b.top()))
        .unwrap_or_else(|| panic!("{header:?} is not drawn above {values:?}: {shown:?}"));
    (h, cells, left.min(h.left()), right.max(h.right()))
}

/// Asserts that `header` is centred in its column and `values` are right-aligned under it: edges
/// and centres meet within the glyphs' side bearings. Returns the header's rect.
fn assert_numbers(shown: &[(String, egui::Rect)], header: &str, values: &[&str]) -> egui::Rect {
    let (h, cells, left, right) = column(shown, header, values);
    for (v, r) in values.iter().zip(&cells) {
        assert!(
            (right - r.right()).abs() <= 3.0,
            "{v:?} ends at {}, its column {header:?} at {right}",
            r.right()
        );
    }
    let mid = (left + right) / 2.0;
    assert!(
        (h.center().x - mid).abs() <= 3.0,
        "{header:?} is centred at {}, its column at {mid}",
        h.center().x
    );
    h
}

/// Asserts that `header` is centred in its column and `values` start at its left.
fn assert_texts(shown: &[(String, egui::Rect)], header: &str, values: &[&str]) {
    let (h, cells, left, right) = column(shown, header, values);
    for (v, r) in values.iter().zip(&cells) {
        assert!(
            (r.left() - left).abs() <= 3.0,
            "{v:?} starts at {}, its column {header:?} at {left}",
            r.left()
        );
    }
    let mid = (left + right) / 2.0;
    assert!(
        (h.center().x - mid).abs() <= 3.0,
        "{header:?} is centred at {}, its column at {mid}",
        h.center().x
    );
    assert!(h.width() + 6.0 < right - left, "{header:?} is narrower than its column");
}

/// Asserts that `value`, drawn in the table row of `anchor` (a text under the header
/// `anchor.0`), is centred under `header`, a header of the same row of headers.
fn assert_centred(shown: &[(String, egui::Rect)], anchor: (&str, &str), header: &str, value: &str) {
    let (head, cells, _, _) = column(shown, anchor.0, &[anchor.1]);
    let row = cells[0];
    let same_line = |a: egui::Rect, b: egui::Rect| (a.center().y - b.center().y).abs() < 3.0;
    let h = shown
        .iter()
        .find(|(t, r)| t == header && same_line(*r, head))
        .map(|(_, r)| *r)
        .unwrap_or_else(|| panic!("{header:?} is not drawn beside {:?}: {shown:?}", anchor.0));
    let v = shown
        .iter()
        .find(|(t, r)| t == value && same_line(*r, row) && r.right() >= h.left() && r.left() <= h.right())
        .map(|(_, r)| *r)
        .unwrap_or_else(|| {
            panic!(
                "{value:?} is not drawn under {header:?} in the row of {:?}: {shown:?}",
                anchor.1
            )
        });
    assert!(
        (v.center().x - h.center().x).abs() <= 2.0,
        "{value:?} is centred at {}, its header {header:?} at {}",
        v.center().x,
        h.center().x
    );
}

/// The texts drawn once windows have faded in.
fn shown(ctx: &egui::Context, app: &mut TradingApp) -> Vec<String> {
    for _ in 0..8 {
        run_frame(ctx, app, vec![]);
    }
    run_frame(ctx, app, vec![]).into_iter().map(|(t, _)| t).collect()
}

/// Clicks the text `label` where a frame drew it and returns the texts drawn afterwards.
fn click(ctx: &egui::Context, app: &mut TradingApp, label: &str) -> Vec<String> {
    let texts = run_frame(ctx, app, vec![]);
    let texts = if texts.iter().any(|(t, _)| t == label) {
        texts
    } else {
        run_frame(ctx, app, vec![])
    };
    let pos = texts
        .iter()
        .find(|(t, _)| t == label)
        .map(|(_, r)| r.center())
        .unwrap_or_else(|| panic!("{label:?} is not drawn: {texts:?}"));
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    run_frame(ctx, app, vec![egui::Event::PointerMoved(pos)]);
    run_frame(ctx, app, vec![button(true)]);
    run_frame(ctx, app, vec![button(false)]);
    shown(ctx, app)
}

/// The amount, quantity and percentage fields of the order window.
fn ticket_fields(app: &TradingApp) -> (String, String, String) {
    let v = app.ticket.as_ref().unwrap().view();
    (v.amount_text.clone(), v.qty_text.clone(), v.pct_text.clone())
}

/// The order window with this frame's inputs.
fn ticket_now(app: &mut TradingApp) -> &mut Ticket {
    let symbol = app.ticket.as_ref().unwrap().symbol().to_string();
    let (inputs, _) = app.ticket_inputs(&symbol, now_us());
    let ticket = app.ticket.as_mut().unwrap();
    ticket.update_inputs(inputs);
    ticket
}

#[test]
fn a_target_is_saved_from_the_dialog_and_a_conflict_reloads_it() {
    let mut r = rig(example_account);
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);
    set_price(app, gw, "600519", 171_000);

    // The row's 计 opens the dialog with the symbol's target and asks for the day's orders again.
    app.tab = Tab::Positions;
    let orders = gw.count("query orders");
    let texts = click(ctx, app, "计");
    let d = app.target_dialog.as_ref().expect("the dialog is open");
    assert_eq!(
        (d.symbol(), d.code(), d.side, d.amount_text.as_str(), d.base_rev()),
        (Some("600519"), None, Side::Buy, "3,000,000.00", 1)
    );
    wait_until(app, "the dialog's orders query", |_| {
        gw.count("query orders") == orders + 1
    });
    // Example 2 at the previous close of 1,700.00 (the mark is 1,710.00): the snapshot's sell order
    // works on the other side and changes nothing.
    for line in [
        "目标 600519",
        "18 手  预估成交额 3,060,000.00",
        "51.10% (总资产 5,988,000.00)",
        "1,362,600.00 / 8 手  完成率 45%",
        "买入 —",
        "1,637,400.00 / 10 手（已扣在途）",
    ] {
        assert!(texts.iter().any(|t| t == line), "{line:?} in {texts:?}");
    }

    // Saving sends the change on the row's version with the note; the answer closes the dialog and
    // becomes the symbol's row.
    let d = app.target_dialog.as_mut().unwrap();
    (d.side, d.amount_text, d.note) = (Side::Sell, "2,500,000".into(), "分两天".into());
    app.send_target_change(ChangeKind::Save, now_us());
    assert!(app.target_dialog.as_ref().unwrap().pending().is_some());
    wait_until(app, "the saved target", |a| a.target_dialog.is_none());
    assert_eq!(gw.count("target set 600519 sell 250000000 base_rev=1 note=分两天"), 1);
    let row = app.positions.target_of(Market::CnA, "600519").unwrap();
    assert_eq!(
        (row.rev, row.side, row.amount, row.note.as_str()),
        (2, Some(Side::Sell), amt("2500000"), "分两天")
    );

    // Another terminal changed the target meanwhile: 5013 with the target as it is now, which
    // the dialog shows and the next change is based on.
    let current = TargetSnapshot {
        rev: 5,
        side: Some(Side::Buy),
        amount: amt("1000000"),
        note: "其他终端".into(),
        ..example_target()
    };
    gw.set(|s| s.target_answer = TargetAnswer::Conflict(current.clone()));
    app.open_target_dialog("600519", now_us());
    assert_eq!(app.target_dialog.as_ref().unwrap().base_rev(), 2);
    app.target_dialog.as_mut().unwrap().amount_text = "2,600,000".into();
    app.send_target_change(ChangeKind::Save, now_us());
    wait_until(app, "the conflict", |a| {
        a.target_dialog.as_ref().is_some_and(|d| d.outcome().is_some())
    });
    let d = app.target_dialog.as_ref().unwrap();
    assert!(matches!(d.outcome(), Some(TargetOutcome::Conflict)));
    assert_eq!(
        (d.side, d.amount_text.as_str(), d.note.as_str(), d.base_rev()),
        (Side::Buy, "1,000,000.00", "其他终端", 5)
    );
    assert_eq!(app.positions.target_of(Market::CnA, "600519"), Some(&current));
    let texts = shown(ctx, app);
    assert!(
        texts.iter().any(|t| t == "目标已被其他连接修改，已重新加载"),
        "{texts:?}"
    );
    gw.set(|s| {
        s.target_answer = TargetAnswer::Apply;
        s.targets = vec![current.clone()];
    });
    app.send_target_change(ChangeKind::Save, now_us());
    wait_until(app, "the save after the conflict", |a| a.target_dialog.is_none());
    assert_eq!(gw.count("target set 600519 buy 100000000 base_rev=5 note=其他终端"), 1);
    assert_eq!(app.positions.target_of(Market::CnA, "600519").map(|r| r.rev), Some(6));

    // Clearing leaves the symbol's row without a target.
    app.open_target_dialog("600519", now_us());
    app.target_dialog.as_mut().unwrap().note.clear();
    app.send_target_change(ChangeKind::Clear, now_us());
    wait_until(app, "the cleared target", |a| a.target_dialog.is_none());
    assert_eq!(gw.count("target clear 600519 - 0 base_rev=6"), 1);
    assert!(!app.positions.target_of(Market::CnA, "600519").unwrap().has_target());

    // The plan tab's ＋目标 opens a new target, its code field starting with the new order form's
    // symbol, held or not.
    app.tab = Tab::Plan;
    app.order_form.symbol = "600000".into();
    click(ctx, app, "＋目标");
    let d = app.target_dialog.as_ref().expect("the dialog of the form's symbol");
    assert_eq!(
        (
            d.symbol(),
            d.code(),
            d.base_rev(),
            d.amount_text.as_str(),
            d.has_target()
        ),
        (Some("600000"), Some("600000"), 0, "", false)
    );
}

#[test]
fn a_target_change_that_fails_says_why_and_can_be_sent_again() {
    let mut r = rig(example_account);
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);
    let zh = texts(Lang::ZhCn);
    app.open_target_dialog("600519", now_us());
    let described =
        |code: u16, slug: &str| format!("目标未保存：{} ({code} {slug})", describe_reject_code(code, Lang::ZhCn));
    let cases = [
        (
            TargetAnswer::Status(5014),
            "20,000,000,000.01",
            "目标未保存：金额超过上限".to_string(),
        ),
        (
            TargetAnswer::Status(5014),
            "1,000,000",
            described(5014, "target_rejected"),
        ),
        (
            TargetAnswer::Status(6003),
            "1,000,000",
            "目标未保存：仓位服务暂不可用 (6003 downstream_unavailable)".to_string(),
        ),
        (
            TargetAnswer::Reject(6001),
            "1,000,000",
            "目标未保存：仓位服务暂不可用 (6001 rate_limited)".to_string(),
        ),
        (
            TargetAnswer::Reject(2206),
            "1,000,000",
            described(2206, "session_account_mismatch"),
        ),
        (TargetAnswer::Status(4004), "1,000,000", "服务器不支持目标".to_string()),
    ];
    for (answer, amount, text) in cases {
        gw.set(|s| s.target_answer = answer);
        app.target_dialog.as_mut().unwrap().amount_text = amount.into();
        app.send_target_change(ChangeKind::Save, now_us());
        wait_until(app, &text, |a| {
            a.target_dialog
                .as_ref()
                .is_some_and(|d| d.pending().is_none() && d.outcome().is_some())
        });
        let d = app.target_dialog.as_ref().unwrap();
        assert_eq!(outcome_text(zh, Lang::ZhCn, d.outcome().unwrap()), text);
        assert_eq!(
            (d.base_rev(), d.blocked(ChangeKind::Save, true)),
            (1, None),
            "{text}: saved again on the same version"
        );
    }
    assert!(shown(ctx, app).iter().any(|t| t == "服务器不支持目标"));
    assert_eq!(gw.count("target set 600519 buy 100000000 base_rev=1"), 5);

    // No answer: after 15 s the change ends as unavailable, and goes out again.
    gw.set(|s| s.target_answer = TargetAnswer::Hold);
    let sent = now_us();
    app.send_target_change(ChangeKind::Save, sent);
    wait_until(app, "the held change", |_| {
        gw.count("target set 600519 buy 100000000 base_rev=1") == 6
    });
    assert_eq!(
        app.sync_target_dialog(sent + QUERY_TIMEOUT_US - 1),
        Some(Duration::from_micros(1))
    );
    assert!(app.target_dialog.as_ref().unwrap().pending().is_some());
    assert_eq!(app.sync_target_dialog(sent + QUERY_TIMEOUT_US), None);
    let d = app.target_dialog.as_ref().unwrap();
    assert_eq!(
        (
            outcome_text(zh, Lang::ZhCn, d.outcome().unwrap()),
            d.blocked(ChangeKind::Save, true)
        ),
        ("目标未保存：仓位服务暂不可用".to_string(), None)
    );

    // A server that does not know target changes refuses them without a request ID: the change
    // ends at once, and saving stays off.
    gw.set(|s| s.target_answer = TargetAnswer::Unknown);
    app.send_target_change(ChangeKind::Save, now_us());
    wait_until(app, "the unknown message", |a| {
        a.target_dialog.as_ref().is_some_and(|d| d.pending().is_none())
    });
    let d = app.target_dialog.as_ref().unwrap();
    assert!(matches!(d.outcome(), Some(TargetOutcome::Unsupported)));
    assert!(!app.positions.targets_served());
    assert_eq!(
        d.blocked(ChangeKind::Save, app.positions.targets_served()),
        Some(Blocked::NotServed)
    );
    let texts = shown(ctx, app);
    assert!(
        texts.iter().any(|t| t == "服务器不支持目标") && texts.iter().any(|t| t == "服务器未提供目标功能"),
        "{texts:?}"
    );
    // Cancel closes the dialog.
    click(ctx, app, "取消");
    assert!(app.target_dialog.is_none());
}

#[test]
fn without_targets_the_target_button_is_off_and_t1_cannot_be_confirmed() {
    let mut r = rig(|s| {
        s.positions = vec![example_position()];
        s.status = [0, 4004, 0];
        s.cash = vec![example_cash()];
    });
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);
    set_price(app, gw, "600519", 171_000);
    assert!(!app.positions.targets_served() && !app.positions.targets_known());
    let now = now_us();
    let table = rows(
        &app.positions.snapshots,
        &app.positions.targets,
        &app.live,
        now,
        app.last_disconnect_us,
    );
    let zh = texts(Lang::ZhCn);
    assert_eq!(
        target_block(zh, true, &table[0], app.positions.targets_served(), false),
        Some("服务器未提供目标功能")
    );

    // The close window: 2,800 shares less the snapshot's 200 working, today's sells unknown.
    app.tab = Tab::Positions;
    let texts = click(ctx, app, "平");
    let v = app.ticket.as_ref().expect("the close window").view();
    assert_eq!(
        (v.side, v.cap, v.t1_unconfirmed, v.pct_off),
        (Side::Sell, Some(2_600), true, None)
    );
    for line in ["平仓 600519 卖出", "无法确认 T+1", "26 手"] {
        assert!(texts.iter().any(|t| t == line), "{line:?} in {texts:?}");
    }
    // Only one order window at a time.
    app.open_ticket(TicketKind::Open, "600519", now_us());
    assert_eq!(app.ticket.as_ref().unwrap().kind(), TicketKind::Close);
    // The plan tab lists the position without a target and says why; ＋目标 is off.
    app.ticket = None;
    app.tab = Tab::Plan;
    let texts = shown(ctx, app);
    // Its title counts nothing: no target, no setting of the manager.
    for line in ["计划", "600519", "28", "服务器未提供目标功能", "＋目标"] {
        assert!(texts.iter().any(|t| t == line), "{line:?} in {texts:?}");
    }
    assert!(!texts.iter().any(|t| t.starts_with("计划 (")), "{texts:?}");
    assert!(!texts.iter().any(|t| t == "暂无计划"), "{texts:?}");
    click(ctx, app, "＋目标");
    assert!(app.target_dialog.is_none(), "＋目标 is off");
}

#[test]
fn the_open_window_buys_half_the_gap_and_closes_on_confirm() {
    let mut r = rig(|s| {
        example_account(s);
        s.new_orders = OrderAnswer::Hold;
    });
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);
    set_price(app, gw, "600519", 171_000);

    // The row's 建 opens the window, which asks for the day's orders again.
    app.tab = Tab::Positions;
    let orders = gw.count("query orders");
    click(ctx, app, "建");
    let ticket = app.ticket.as_ref().expect("the open window");
    assert_eq!(
        (ticket.kind(), ticket.symbol(), ticket.view().price_text.as_str()),
        (TicketKind::Open, "600519", "1710.00")
    );
    wait_until(app, "the window's orders query", |_| {
        gw.count("query orders") == orders + 1
    });

    // Example 7a: 50% of the gap of 1,637,400.00 is 5 lots.
    let texts = click(ctx, app, "50%");
    assert_eq!(ticket_fields(app), ("855,000.00".into(), "5".into(), "50".into()));
    for line in [
        "委托金额 855,000.00",
        "＝ 差额 52.22%",
        "＝ 账户 14.28%",
        "买入 3,000,000.00 (11-02)  今日成交 1,362,600.00 (45.42%)",
    ] {
        assert!(texts.iter().any(|t| t == line), "{line:?} in {texts:?}");
    }
    assert!(
        app.ticket.as_ref().unwrap().view().cash.is_none(),
        "1,200,000.00 is enough"
    );

    // 确定 sends the limit order for the day and closes the window; the order list has it pending.
    let before = now_us();
    click(ctx, app, "确定");
    let after = now_us();
    assert!(app.ticket.is_none(), "the window closed");
    let client_ref = sent_ref(&app.order_feedback);
    let row = app.orders.find_by_client_ref(client_ref).unwrap();
    assert_eq!(
        (row.symbol.as_str(), row.side, row.qty, row.price, row.status),
        ("600519", Some(Side::Buy), 500, Some(px(171_000)), OrdStatus::PendingNew)
    );

    // Opened again, the pending order works: the gap is 782,400.00 and the progress carries `*`.
    app.open_ticket(TicketKind::Open, "600519", now_us());
    let v = app.ticket.as_ref().unwrap().view();
    assert_eq!(
        (v.base, v.base_marked, v.progress_text(), v.same.shares),
        (Some(amt("782400")), true, "45.42%*".to_string(), 500)
    );
    // Unanswered for 10 s it no longer counts; the window is woken when that happens.
    let (inputs, _) = app.ticket_inputs("600519", before + PENDING_TTL_US);
    assert_eq!(inputs.buy.shares, 500);
    let wake = app.sync_positions(after).unwrap();
    assert!(wake <= Duration::from_micros(PENDING_TTL_US + 1), "{wake:?}");
    let (inputs, _) = app.ticket_inputs("600519", after + PENDING_TTL_US + 1);
    assert_eq!(inputs.buy.shares, 0);
    let ticket = app.ticket.as_mut().unwrap();
    ticket.update_inputs(inputs);
    assert_eq!(
        (ticket.view().base, ticket.view().base_marked),
        (Some(amt("1637400")), false)
    );
}

#[test]
fn orders_of_other_terminals_enter_the_gap_at_once() {
    let mut r = rig(example_account);
    let (app, gw, _) = (&mut r.app, &r.gw, &r.ctx);
    set_price(app, gw, "600519", 171_000);

    // Another terminal left 2 lots at 1,710.00 in the off-hours queue after the login's query;
    // opening the window asks again, and the gap takes them off (example 7b).
    gw.set(|s| {
        s.extra_orders = vec![other_order(
            920,
            "600519",
            Side::Buy,
            200,
            171_000,
            OrdStatus::PendingNew,
        )]
    });
    app.open_ticket(TicketKind::Open, "600519", now_us());
    wait_until(app, "the queued order", |a| {
        a.orders.find(920).is_some_and(|o| o.is_queued())
    });
    let ticket = ticket_now(app);
    ticket.shortcut(50);
    let v = ticket.view();
    assert_eq!(
        (v.base, v.base_marked, v.progress_text()),
        (Some(amt("1295400")), true, "45.42%*".to_string())
    );
    assert_eq!(
        order_line(texts(Lang::ZhCn), v),
        ["委托金额 684,000.00", "＝ 差额 52.80%*", "＝ 账户 11.42%"]
    );

    // Another terminal's new order reaches every terminal with its 150=0 report: it works at once.
    let er = FixReport {
        market: Market::CnA,
        exchange: Some(Exchange::Sse),
        symbol: "600519".into(),
        order_qty: 100,
        price: Some(px(170_000)),
        leaves_qty: 100,
        ..fix_report(950, "Nrcrr9idbTo950", None, ExecType::New, OrdStatus::New, 800)
    };
    let fix = Bytes::from(encode_exec_report(
        &er,
        &Header::for_market(Market::CnA, "KUNLUN-ORD", 800, false, T0),
    ));
    gw.push(Downstream::ExecReport(ExecReport {
        reply_seq: 800,
        full_account: ACCOUNT.parse().unwrap(),
        fix,
    }));
    wait_until(app, "the other terminal's order", |a| {
        a.orders.find(950).is_some_and(|o| o.is_open() && o.symbol == "600519")
    });
    let ticket = ticket_now(app);
    let v = ticket.view();
    assert_eq!(
        (v.same.shares, v.same.amount, v.base),
        (300, amt("512000"), Some(amt("1125400")))
    );
    assert_eq!(
        ticket_fields(app),
        ("684,000.00".into(), "4".into(), "50".into()),
        "the percentage typed stays"
    );
}

#[test]
fn the_close_window_stays_within_the_sellable_shares() {
    // Example 10 on 600000: 2,000 shares at the open, 200 sold for 342,400.00 today, 300 working
    // at 1,712.00, a sell target of 1,000,000.00.
    let mut r = rig(|s| {
        s.positions = vec![PositionSnapshot {
            q_open: 2_000,
            ..held("600000", 1_800, 171_000)
        }];
        s.targets = vec![TargetSnapshot {
            symbol: "600000".into(),
            side: Some(Side::Sell),
            amount: amt("1000000"),
            day_buy_qty: 0,
            day_buy_amt: Amount::ZERO,
            day_sell_qty: 200,
            day_sell_amt: amt("342400"),
            ..example_target()
        }];
        s.cash = vec![example_cash()];
        s.extra_orders = vec![other_order(930, "600000", Side::Sell, 300, 171_200, OrdStatus::New)];
        s.new_orders = OrderAnswer::Hold;
    });
    let (app, gw, _) = (&mut r.app, &r.gw, &r.ctx);
    set_price(app, gw, "600000", 171_000);
    app.open_ticket(TicketKind::Close, "600000", now_us());
    let ticket = ticket_now(app);
    let v = ticket.view();
    // The working sells come off the gap (144,000.00) and off the sellable shares (1,500), once each.
    assert_eq!(
        (v.progress_text(), v.base, v.base_marked, v.cap, v.t1_unconfirmed),
        ("34.24%*".to_string(), Some(amt("144000")), true, Some(1_500), false)
    );
    ticket.shortcut(100);
    assert_eq!((ticket.view().shares, ticket.view().over_gap()), (Some(100), true));
    assert_eq!(order_line(texts(Lang::ZhCn), ticket.view())[1], "＝ 差额 118.75%*");
    // More than may be sold is cut to the sellable shares.
    ticket.set_qty_text("20");
    assert_eq!((ticket.view().shares, ticket.view().clamped), (Some(1_500), true));
    // The row's 平 knows the same sellable shares.
    let now = now_us();
    let table = rows(
        &app.positions.snapshots,
        &app.positions.targets,
        &app.live,
        now,
        app.last_disconnect_us,
    );
    let row = table.iter().find(|r| r.symbol == "600000").unwrap();
    let (_, sell) = both_sides(
        app.orders.rows(false),
        "600000",
        now,
        app.last_disconnect_us,
        row.live.price,
    );
    assert_eq!(
        sell_cap(
            row.qty(),
            row.q_open(),
            app.positions.sold_today(Market::CnA, "600000"),
            sell.shares
        ),
        1_500
    );
    app.confirm_ticket();
    let row = app.orders.find_by_client_ref(sent_ref(&app.order_feedback)).unwrap();
    assert_eq!(
        (row.side, row.qty, row.price),
        (Some(Side::Sell), 1_500, Some(px(171_000)))
    );
}

#[test]
fn the_order_windows_of_a_short_row_sell_more_and_buy_it_back() {
    // 600036 300 short at 10.00; 300750 never held, with a sell target of 200,000.00.
    let mut r = rig(|s| {
        s.positions = vec![held("600036", -300, 1_000)];
        s.targets = vec![TargetSnapshot {
            symbol: "300750".into(),
            side: Some(Side::Sell),
            amount: amt("200000"),
            day_buy_qty: 0,
            day_buy_amt: Amount::ZERO,
            day_sell_qty: 0,
            day_sell_amt: Amount::ZERO,
            ..example_target()
        }];
        s.cash = vec![example_cash()];
        s.new_orders = OrderAnswer::Hold;
    });
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);
    set_price(app, gw, "600036", 1_000);
    let zh = texts(Lang::ZhCn);

    // 平 buys the short back: 3 lots at the mark, no T+1, the cash checked.
    app.tab = Tab::Positions;
    let texts = click(ctx, app, "平");
    let tk = app.ticket.as_ref().expect("the close window");
    let v = tk.view();
    assert_eq!(
        (tk.kind(), tk.side(), v.cap, v.odd_lot, v.t1_unconfirmed, v.base),
        (TicketKind::Close, Side::Buy, Some(300), 0, false, Some(amt("3000")))
    );
    for line in ["平仓 600036 买入", "买回空头持仓", "可买回", "3 手"] {
        assert!(texts.iter().any(|t| t == line), "{line:?} in {texts:?}");
    }
    click(ctx, app, "100%");
    assert_eq!(ticket_fields(app), ("3,000.00".into(), "3".into(), "100".into()));
    assert_eq!(app.ticket.as_ref().unwrap().view().cash, None, "1,200,000.00 is enough");
    click(ctx, app, "确定");
    assert!(app.ticket.is_none(), "the window closed");
    let row = app.orders.find_by_client_ref(sent_ref(&app.order_feedback)).unwrap();
    assert_eq!(
        (row.symbol.as_str(), row.side, row.qty, row.price),
        ("600036", Some(Side::Buy), 300, Some(px(1_000)))
    );

    // The buy works now: 平 has nothing left to buy back and says why.
    let now = now_us();
    let all = rows(
        &app.positions.snapshots,
        &app.positions.targets,
        &app.live,
        now,
        app.last_disconnect_us,
    );
    let short = all.iter().find(|r| r.symbol == "600036").unwrap();
    {
        let env = RowEnv::of(app, now);
        let orders = env.orders(short);
        assert_eq!(
            (orders.open, orders.close.map(|c| (c.side, c.shares))),
            (Some(Side::Sell), Some((Side::Buy, 0)))
        );
        assert_eq!(
            buttons(zh, env.flags, short, &orders)[2].block,
            Some("在途买单已覆盖空头持仓")
        );
    }
    click(ctx, app, "平");
    assert!(app.ticket.is_none(), "平 is off");

    // 建 sells more, in whole lots, with no cap and no cash check; without a sell target the
    // percentage is off.
    let texts = click(ctx, app, "建");
    let tk = app.ticket.as_ref().expect("the open window");
    let v = tk.view();
    assert_eq!(
        (tk.kind(), tk.side(), v.short, v.cap, v.pct_off),
        (
            TicketKind::Open,
            Side::Sell,
            Some(ShortMove::Add),
            None,
            Some(PctOff::NoSellTarget)
        )
    );
    for line in ["建仓 600036 卖出", "增加空头持仓", "未设置卖出目标"] {
        assert!(texts.iter().any(|t| t == line), "{line:?} in {texts:?}");
    }
    ticket_now(app).set_qty_text("5");
    let v = app.ticket.as_ref().unwrap().view();
    assert_eq!((v.shares, v.cash, v.confirm), (Some(500), None, Ok(())));
    click(ctx, app, "确定");
    let row = app.orders.find_by_client_ref(sent_ref(&app.order_feedback)).unwrap();
    assert_eq!(
        (row.symbol.as_str(), row.side, row.qty, row.price),
        ("600036", Some(Side::Sell), 500, Some(px(1_000)))
    );

    // A row of the plan tab without a position: 建 takes the side of its target, a sell that opens
    // a short position on the gap of the target.
    wait_until(app, "300750's mark", |a| a.live.get(Market::CnA, "300750").is_some());
    app.open_ticket(TicketKind::Open, "300750", now_us());
    let tk = app.ticket.as_ref().expect("the open window of 300750");
    assert_eq!(
        (tk.side(), tk.view().short, tk.view().base, tk.view().cap),
        (Side::Sell, Some(ShortMove::Open), Some(amt("200000")), None)
    );
}

#[test]
fn the_cash_check_warns_and_never_blocks() {
    // 1,000,000.00 recallable; another terminal's 2 lots at 1,710.00 wait in the off-hours queue,
    // which the position service does not know yet.
    let mut r = rig(|s| {
        example_account(s);
        s.cash = vec![CashSnapshot {
            recallable: amt("1000000"),
            ..example_cash()
        }];
        s.extra_orders = vec![other_order(
            920,
            "600519",
            Side::Buy,
            200,
            171_000,
            OrdStatus::PendingNew,
        )];
        s.new_orders = OrderAnswer::Reject(5010);
    });
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);
    set_price(app, gw, "600519", 171_000);
    let warning = "超过可用资金（可用 1,000,000.00，扣除未回报买单后 658,000.00）";
    app.open_ticket(TicketKind::Open, "600519", now_us());
    ticket_now(app).shortcut(50);
    let v = app.ticket.as_ref().unwrap().view();
    assert_eq!((v.amount, v.confirm), (Some(amt("684000")), Ok(())));
    assert_eq!(cash_text(texts(Lang::ZhCn), &v.cash.unwrap()), warning);
    assert!(shown(ctx, app).iter().any(|t| t == warning));

    // Sent all the same; the server's rejection shows as any rejected order does.
    click(ctx, app, "确定");
    assert!(app.ticket.is_none());
    wait_until(app, "the rejection", |a| {
        a.orders
            .find(REFUSED_ORDER_ID)
            .is_some_and(|o| o.status == OrdStatus::Rejected)
    });
    let notice = app.notices.newest_first().next().unwrap();
    assert!(
        matches!(notice.kind, NoticeKind::OrderRejected { code: 5010 }),
        "{:?}",
        notice.kind
    );
    // The check before sending is the same as before: the rejected order does not work.
    app.open_ticket(TicketKind::Open, "600519", now_us());
    ticket_now(app).shortcut(50);
    assert_eq!(
        app.ticket
            .as_ref()
            .unwrap()
            .view()
            .cash
            .map(|w| cash_text(texts(Lang::ZhCn), &w))
            .as_deref(),
        Some(warning)
    );

    // The cash query of the next regular refresh fails: the cash kept from before is not checked
    // against.
    gw.set(|s| s.status = [0, 0, 6003]);
    sync_and_wait(app, gw, now_us() + REFRESH_PERIOD_US, 2);
    assert_eq!(app.positions.cash.len(), 1, "the tab keeps the cash");
    assert_eq!(ticket_now(app).view().cash, None);
    assert!(!shown(ctx, app).iter().any(|t| t.starts_with("超过可用资金")));
}

/// The symbols among `candidates` drawn in `shown`, top to bottom.
fn listed(shown: &[(String, egui::Rect)], candidates: &[&str]) -> Vec<String> {
    let mut rows: Vec<&(String, egui::Rect)> = shown.iter().filter(|(t, _)| candidates.contains(&t.as_str())).collect();
    rows.sort_by(|a, b| a.1.top().total_cmp(&b.1.top()));
    rows.into_iter().map(|(t, _)| t.clone()).collect()
}

#[test]
fn the_positions_tab_lists_held_symbols_and_the_plan_tab_held_and_targeted_ones() {
    // 600519 held with a buy target; 000001 held without a target; 600036 closed today with a
    // profit; 000002 flat with a sell target and today's sells; 300750 never held, with a buy
    // target.
    // 600036: 500 of the open sold for 5,200.00 at a previous close of 10.00, fee 5.00.
    let sold = PnlAmounts {
        trading: amt("200"),
        day_pnl: amt("200"),
        fee: amt("5"),
        day_net: amt("195"),
        realized: amt("1200"),
        cum_realized: amt("1200"),
        ..PnlAmounts::default()
    };
    let closed = PositionSnapshot {
        q_open: 500,
        qty: 0,
        figures: sold,
        ..held("600036", 0, 1_000)
    };
    let flat = PositionSnapshot {
        q_open: 500,
        qty: 0,
        figures: PnlAmounts::default(),
        ..held("000002", 0, 900)
    };
    let no_legs = TargetSnapshot {
        day_buy_qty: 0,
        day_buy_amt: Amount::ZERO,
        day_sell_qty: 0,
        day_sell_amt: Amount::ZERO,
        ..example_target()
    };
    let mut r = rig(|s| {
        s.positions = vec![example_position(), held("000001", 10_000, 1_000), closed, flat];
        // 600036's fills of the day not matched; 000002's 500 sold at 9.00 unmatched.
        s.intraday = vec![
            Some(example_matched()),
            None,
            None,
            Some(IntradayFigures {
                open_qty: -500,
                open_cost: amt("-4500"),
                ..IntradayFigures::default()
            }),
        ];
        s.targets = vec![
            example_target(),
            TargetSnapshot {
                symbol: "000002".into(),
                side: Some(Side::Sell),
                amount: amt("100000"),
                day_sell_qty: 500,
                day_sell_amt: amt("4500"),
                ..no_legs.clone()
            },
            TargetSnapshot {
                symbol: "300750".into(),
                amount: amt("200000"),
                ..no_legs
            },
        ];
        s.cash = vec![example_cash()];
    });
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);
    // Every row in view: taller tabs.
    app.tabs_height = 360.0;
    set_price(app, gw, "600519", 171_000);
    set_price(app, gw, "000001", 1_000);
    // 000002, sold out today at 9.00, marked at 9.00: its today's PnL and today realized are zero.
    set_price(app, gw, "000002", 900);
    let symbols = ["600519", "000001", "600036", "000002", "300750"];

    // Positions: the held symbols, then 600036 closed today (traded, its fills of the day not
    // known); 000002 sold out at its mark has today unrealized and realized zero and is not listed.
    // The position closed today keeps its PnL in the summary: trading 5,400.00 + 195.00, to date
    // 88,000.00 + 1,200.00, today unrealized without its split (its fills not matched).
    // 4,788,000.00 and 100,000.00 are 98% and 2% of the value; the flat row has 0% and its
    // quantity 0.
    app.tab = Tab::Positions;
    let shown = settled_frame(ctx, app);
    assert_eq!(listed(&shown, &symbols), ["600519", "000001", "600036"]);
    let has = |text: &str| shown.iter().any(|(t, _)| t == text);
    assert!(has("0%") && has("0"), "{shown:?}");
    assert!(
        has("持仓 (3)")
            && has("计划 (3)")
            && has("98%")
            && has("2%")
            && has("5,595.00")
            && has("89,200.00")
            && has("4,000.00*"),
        "{shown:?}"
    );
    assert!(!has("＋目标") && !has("暂无持仓"), "{shown:?}");

    // Plan: every held symbol, with a target or not, then every symbol with a target, flat or never
    // held; the quantity only where there is one, the target columns only where there is a target.
    app.tab = Tab::Plan;
    let shown = settled_frame(ctx, app);
    assert_eq!(listed(&shown, &symbols), ["600519", "000001", "000002", "300750"]);
    let has = |text: &str| shown.iter().any(|(t, _)| t == text);
    for text in [
        "28",
        "100",
        "10.00",
        "45%",
        "卖出 (11-02)",
        "100,000.00",
        "4,500.00",
        "4%",
        "200,000.00",
        "0%",
        "＋目标",
    ] {
        assert!(has(text), "{text:?} in {shown:?}");
    }
    assert_eq!(
        shown.iter().filter(|(t, _)| t == "计").count(),
        4,
        "each row has its actions"
    );
    // 000001's row ends with its mark: no text is drawn right of it (its empty cells take no room).
    let rect = |text: &str| shown.iter().find(|(t, _)| t == text).map(|(_, r)| *r).unwrap();
    let (row, mark) = (rect("000001"), rect("10.00"));
    let filled: Vec<&(String, egui::Rect)> = shown.iter().filter(|(t, _)| !t.is_empty()).collect();
    assert!(
        filled
            .iter()
            .all(|(_, r)| (r.center().y - row.center().y).abs() > 6.0 || r.left() <= mark.right()),
        "{shown:?}"
    );
    assert!(
        filled.iter().any(|(t, r)| t == "100,000.00" && r.left() > mark.right()),
        "000002's target amount is right of the marks"
    );

    // The first row's 计 opens the dialog of its symbol.
    click(ctx, app, "计");
    assert_eq!(app.target_dialog.as_ref().and_then(|d| d.symbol()), Some("600519"));
}

#[test]
fn the_positions_tab_shows_the_liquidation_cost_and_keeps_a_round_ended_today() {
    // 600519 of example 1 with its round; 600036, the 500 of the open sold out today at 10.00 and
    // marked by the server at 10.00 (a flat symbol without a target is not subscribed; its 500 sold
    // unmatched are worth nothing against the mark): nothing of the day is left to show but its
    // round, which ended at a liquidation cost of 10.40.
    let sold_out = PositionSnapshot {
        q_open: 500,
        qty: 0,
        avg_cost: None,
        avg_px: None,
        figures: PnlAmounts::default(),
        ..held("600036", 0, 1_000)
    };
    let sold = IntradayFigures {
        open_qty: -500,
        open_cost: amt("-5000"),
        ..IntradayFigures::default()
    };
    let ended = RoundCosts {
        ended_lc: Some(px(1_040)),
        ended_qty: 500,
        ..RoundCosts::default()
    };
    let mut r = rig(|s| {
        example_account(s);
        s.positions.push(sold_out);
        s.intraday = vec![Some(example_matched()), Some(sold)];
        s.rounds = vec![Some(example_round()), Some(ended)];
    });
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);
    app.tabs_height = 360.0;
    set_price(app, gw, "600519", 171_000);
    assert_eq!(gw.positions_kinds(), [QueryKind::PositionsDrawdown]);
    let symbols = ["600519", "600036"];
    let zh = texts(Lang::ZhCn);

    // Both rows are listed; the liquidation cost of the running round and, for the flat row, of the
    // round that ended today, under their header right after the established cost.
    app.tab = Tab::Positions;
    let shown = settled_frame(ctx, app);
    assert_eq!(listed(&shown, &symbols), symbols);
    let has = |text: &str| shown.iter().any(|(t, _)| t == text);
    assert!(has("持仓 (2)") && has("0%") && has("4,000.00"), "{shown:?}");
    let lc = assert_numbers(&shown, zh.pos_col_liq_cost, &["1703.35", "10.40"]);
    assert!(
        drawn_rect(&shown, zh.pos_col_avg_cost).right() < lc.left(),
        "right of the established cost"
    );
    assert!(lc.right() < drawn_rect(&shown, "1710.00").left(), "left of the mark");
    let all = app.positions.rows(&app.live, now_us(), app.last_disconnect_us);
    let flat = all.iter().find(|r| r.symbol == "600036").unwrap();
    assert_eq!((flat.qty(), flat.ended_round()), (0, Some((px(1_040), 500))));
    assert!(!shows_today(flat) && ended_today(flat), "listed for its round alone");

    // A server that predates the rounds answers with the matched fills alone: no liquidation cost,
    // the flat row goes (nothing of its day to show), the day's split is still known.
    gw.set(|s| s.positions_body = PositionsBody::Intraday);
    sync_and_wait(app, gw, now_us() + REFRESH_PERIOD_US, 2);
    assert!(app.positions.rounds.is_empty() && app.positions.intraday.len() == 2);
    let shown = settled_frame(ctx, app);
    let has = |text: &str| shown.iter().any(|(t, _)| t == text);
    assert_eq!(listed(&shown, &symbols), ["600519"]);
    assert!(
        has("持仓 (1)") && has("4,000.00") && has(zh.pos_col_liq_cost) && has("1708.00"),
        "{shown:?}"
    );
    assert!(!has("1703.35") && !has("10.40"), "{shown:?}");
    // One that knows neither answers with the positions alone: the flat row is listed again as
    // before, its fills of the day not known, without a liquidation cost.
    gw.set(|s| s.positions_body = PositionsBody::Plain);
    sync_and_wait(app, gw, now_us() + 2 * REFRESH_PERIOD_US, 3);
    assert!(app.positions.rounds.is_empty() && app.positions.intraday.is_empty() && app.positions.snapshots.len() == 2);
    let shown = settled_frame(ctx, app);
    let has = |text: &str| shown.iter().any(|(t, _)| t == text);
    assert_eq!(listed(&shown, &symbols), symbols);
    assert!(has("持仓 (2)") && !has("1703.35") && !has("10.40"), "{shown:?}");
    // Every query asked for the drawdowns.
    assert_eq!(gw.positions_kinds(), [QueryKind::PositionsDrawdown; 3]);
}

/// A drawdown window started on `since_day` at `base`, with its high and max drawdown.
fn window(since_day: u32, base: &str, peak: &str, mdd: &str) -> DrawdownWindow {
    DrawdownWindow {
        since_day,
        base: amt(base),
        peak: amt(peak),
        mdd: amt(mdd),
    }
}

/// An account PnL row of `market` and `ccy` on the market-data day.
fn pnl_row(market: Market, ccy: Ccy) -> PnlSnapshot {
    PnlSnapshot {
        market,
        ccy,
        trading_day: MD_DAY,
        positions: 1,
        figures: PnlAmounts::default(),
    }
}

/// The texts of a drawdown view's two cells, `—` for none.
fn dd_texts(v: &DrawdownView) -> (String, String) {
    let text = |t: Option<String>| t.unwrap_or_else(|| "—".into());
    (text(v.mdd_cell().text), text(v.recovery_cell().text))
}

#[test]
fn the_drawdowns_come_with_the_positions_and_the_accounts_pnl() {
    // Example 1's 600519 measured since 2026-10-20, its high 90,000.00 and 2,000.00 below it as
    // the server counted it; 600036 sold out today after a round of 300.00 / 1,200.00. The account's
    // A-share CNY window since the same day: high 95,000.00, max drawdown 1,000.00; deposits
    // 1,200,000.00.
    let sold_out = PositionSnapshot {
        q_open: 500,
        qty: 0,
        avg_cost: None,
        avg_px: None,
        figures: PnlAmounts::default(),
        ..held("600036", 0, 1_000)
    };
    let running = DrawdownTrack {
        window: Some(window(20_261_020, "0", "90000", "2000")),
        ended: None,
    };
    let sold = DrawdownTrack {
        window: None,
        ended: Some(DrawdownEnded {
            mdd: amt("300"),
            pnl: amt("1200"),
        }),
    };
    let account = window(20_261_020, "0", "95000", "1000");
    let mut r = rig(|s| {
        example_account(s);
        s.positions.push(sold_out);
        s.intraday = vec![Some(example_matched()), None];
        s.rounds = vec![
            Some(example_round()),
            Some(RoundCosts {
                ended_lc: Some(px(1_040)),
                ended_qty: 500,
                ..RoundCosts::default()
            }),
        ];
        s.drawdowns = vec![running, sold];
        s.pnl = vec![pnl_row(Market::Fx, Ccy::USD), pnl_row(Market::CnA, Ccy::CNY)];
        s.pnl_drawdowns = vec![None, Some(account)];
    });
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);
    assert_eq!(
        (gw.positions_kinds(), gw.pnl_kinds()),
        (vec![QueryKind::PositionsDrawdown], vec![QueryKind::AccountPnlDrawdown])
    );
    assert_eq!(
        (app.positions.drawdowns.clone(), app.positions.account_window()),
        (vec![running, sold], AccountWindow::Known(Some(account)))
    );
    assert_eq!(app.positions.deposits(), Some(amt("1200000")));
    let row_of = |rows: &[crate::model::positions::PositionRow], symbol: &str| {
        rows.iter().find(|r| r.symbol == symbol).cloned().unwrap()
    };

    // At the server's 1,708.00: 82,400.00 to date, 7,600.00 below the high: 0.63% of the
    // deposits and 82,400.00 ÷ 7,600.00 = 10.84; the summary 12,600.00 below 95,000.00: 1.05%
    // and 6.54.
    let server = app.positions.rows(&LivePrices::default(), now_us(), 0);
    let v = DrawdownView::of_row(&row_of(&server, "600519"), app.positions.deposits());
    assert_eq!(dd_texts(&v), ("0.63%".into(), "10.84".into()));
    assert_eq!(
        dd_texts(&app.positions.totals(&server).drawdown),
        ("1.05%".into(), "6.54".into())
    );

    // At the live 1,710.00: 88,000.00 to date, the position 2,000.00 below its high (0.17%, 44.00),
    // the account 7,000.00 below its own (0.58%, 12.57); the flat row 0.00% and 0.00 with the round
    // that ended today on hover.
    set_price(app, gw, "600519", 171_000);
    let all = app.positions.rows(&app.live, now_us(), app.last_disconnect_us);
    let held_row = row_of(&all, "600519");
    let v = DrawdownView::of_row(&held_row, app.positions.deposits());
    assert_eq!(dd_texts(&v), ("0.17%".into(), "44.00".into()));
    assert_eq!(
        v.recovery_cell().hover,
        [DrawdownLine::Ratio {
            node: DrawdownNode::Position,
            pnl: amt("88000"),
            mdd: amt("2000"),
            centi: 4_400
        }]
    );
    let v = DrawdownView::of_row(&row_of(&all, "600036"), app.positions.deposits());
    assert_eq!(
        (dd_texts(&v), v.mdd_cell().hover),
        (
            ("0.00%".into(), "0.00".into()),
            vec![DrawdownLine::Ended {
                mdd_bp: Some(3),
                centi: 400
            }]
        )
    );
    let sums = app.positions.totals(&all);
    assert_eq!(
        (sums.day.to_date, dd_texts(&sums.drawdown)),
        (amt("88000"), ("0.58%".into(), "12.57".into()))
    );
    // As the tabs show them: the rows' figures over the deposits, the round that ended on the flat
    // row; the summary's the account's; every hover's third line the same note on the deposits.
    let zh = texts(Lang::ZhCn);
    let [mdd, recovery] = drawdown_cells(zh, &DrawdownView::of_row(&held_row, app.positions.deposits()));
    assert_eq!(
        (mdd.text.as_str(), mdd.color, recovery.text.as_str(), recovery.color),
        ("0.17%", None, "44.00", Some(crate::theme::PRICE_UP))
    );
    assert_eq!(mdd.hover, "高点 90,000.00 · 当前 88,000.00 · 回撤 2,000.00 ÷ 1,200,000.00 = 0.17%\n起算日 2026-10-20 · 已计入最大回撤 2,000.00\n分母为初始资金");
    assert_eq!(recovery.hover, "本轮盈亏 88,000.00 ÷ 最大回撤 2,000.00 = 44.00");
    let flat = drawdown_cells(
        zh,
        &DrawdownView::of_row(&row_of(&all, "600036"), app.positions.deposits()),
    );
    for (cell, text) in flat.iter().zip(["0.00%", "0.00"]) {
        assert_eq!(
            (cell.text.as_str(), cell.color, cell.hover.as_str()),
            (text, None, "今日结束的一轮 · 最大回撤 0.03% · 恢复因子 4.00")
        );
    }
    let summary = summary_cells(zh, &sums);
    assert_eq!(
        (
            summary[14].value.as_str(),
            summary[14].color,
            summary[15].value.as_str(),
            summary[15].color
        ),
        ("0.58%", None, "12.57", Some(crate::theme::PRICE_UP))
    );
    assert_eq!(summary[14].hover, "高点 95,000.00 · 当前 88,000.00 · 回撤 7,000.00 ÷ 1,200,000.00 = 0.58%\n起算日 2026-10-20 · 已计入最大回撤 1,000.00\n分母为初始资金");
    assert_eq!(
        summary[15].hover,
        "区间盈亏 88,000.00 ÷ 最大回撤 7,000.00 = 12.57\n区间盈亏 = 至今盈亏 – 起算日 2026-10-20 的至今盈亏"
    );
    // The summary is the positions tab's: its last two figures right-aligned under their centred
    // labels. The plan tab has none.
    app.tab = Tab::Positions;
    let shown = settled_frame(ctx, app);
    assert!(shown.iter().any(|(t, _)| t == "88,000.00"), "{shown:?}");
    assert_numbers(&shown, zh.pos_col_mdd, &["0.58%"]);
    assert_numbers(&shown, zh.pos_col_recovery, &["12.57"]);
    app.tab = Tab::Plan;
    let shown = settled_frame(ctx, app);
    assert!(
        !shown
            .iter()
            .any(|(t, _)| t == zh.pos_col_mdd || t == zh.pos_col_recovery || t == zh.pos_equity || t == "88,000.00"),
        "{shown:?}"
    );
    // The positions table: the two columns after the last `%`, the row's figures under them.
    app.tab = Tab::Positions;
    let shown = settled_frame(ctx, app);
    let mdd_header = assert_numbers(&shown, zh.pos_col_mdd, &["0.17%"]);
    let recovery_header = assert_numbers(&shown, zh.pos_col_recovery, &["44.00"]);
    let pct_header = shown
        .iter()
        .filter(|(t, r)| t == "%" && (r.center().y - mdd_header.center().y).abs() < 4.0)
        .map(|(_, r)| *r)
        .max_by(|a, b| a.left().total_cmp(&b.left()))
        .unwrap();
    assert!(
        pct_header.right() < mdd_header.left() && mdd_header.right() < recovery_header.left(),
        "{pct_header:?} {mdd_header:?} {recovery_header:?}"
    );
    // In a window of the size at start the summary fits beside the left panel, its last figure
    // in view.
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::from(super::WINDOW_SIZE));
    let mut at_start = || {
        drawn(&ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| app.frame(ctx),
        ))
        .0
    };
    for _ in 0..3 {
        at_start();
    }
    let shown = at_start();
    let (funds, last) = (drawn_rect(&shown, zh.pos_cash), drawn_rect(&shown, "12.57"));
    assert!(
        funds.left() > super::SIDE_PANEL_WIDTH && last.right() <= screen.right(),
        "{funds:?} … {last:?} in {screen:?}"
    );

    // Before the account's first close: — and —, starting at the next close.
    gw.set(|s| s.pnl_drawdowns = vec![None, None]);
    sync_and_wait(app, gw, now_us() + REFRESH_PERIOD_US, 2);
    assert_eq!(app.positions.totals(&all).drawdown.status, DrawdownStatus::Pending);
    let summary = summary_cells(zh, &app.positions.totals(&all));
    assert_eq!(
        [
            (summary[14].value.as_str(), summary[14].hover.as_str()),
            (summary[15].value.as_str(), summary[15].hover.as_str())
        ],
        [("—", "下次收盘后开始计算"), ("—", "")]
    );

    // A server that predates the drawdowns: kind 5 argument 3 answered with the rounds (body 11)
    // or the positions alone (body 3), kind 6 argument 1 with the rows alone (body 4); every
    // drawdown shows — and —, and the rest reads as before.
    for (body, step) in [(PositionsBody::Costs, 3), (PositionsBody::Plain, 4)] {
        gw.set(|s| {
            s.positions_body = body;
            s.pnl_body = PnlBody::Plain;
        });
        sync_and_wait(app, gw, now_us() + step * REFRESH_PERIOD_US, step as usize);
        assert!(
            app.positions.drawdowns.is_empty()
                && app.positions.pnl_drawdowns.is_empty()
                && app.positions.pnl.len() == 2
        );
        assert_eq!((app.positions.snapshots.len(), app.positions.failure()), (2, None));
        let all = app.positions.rows(&app.live, now_us(), app.last_disconnect_us);
        for row in &all {
            assert_eq!(
                dd_texts(&DrawdownView::of_row(row, app.positions.deposits())),
                ("—".into(), "—".into()),
                "{}",
                row.symbol
            );
        }
        assert_eq!(
            (
                app.positions.account_window(),
                dd_texts(&app.positions.totals(&all).drawdown)
            ),
            (AccountWindow::Unknown, ("—".into(), "—".into()))
        );
        let summary = summary_cells(zh, &app.positions.totals(&all));
        assert!(
            summary[14..]
                .iter()
                .all(|c| c.value == "—" && c.hover.is_empty() && c.color.is_none()),
            "{:?}",
            &summary[14..]
        );
    }
    assert_eq!(gw.pnl_kinds(), [QueryKind::AccountPnlDrawdown; 4]);

    // A failed account PnL answer keeps the window and is named on the tabs.
    gw.set(|s| {
        s.positions_body = PositionsBody::Drawdown;
        s.pnl_body = PnlBody::Drawdown;
        s.pnl_drawdowns = vec![None, Some(account)];
    });
    sync_and_wait(app, gw, now_us() + 5 * REFRESH_PERIOD_US, 5);
    assert_eq!(app.positions.account_window(), AccountWindow::Known(Some(account)));
    gw.set(|s| s.pnl_status = 6003);
    sync_and_wait(app, gw, now_us() + 6 * REFRESH_PERIOD_US, 6);
    assert_eq!(
        (app.positions.failure(), app.positions.account_window()),
        (Some(QueryFailure::Status(6003)), AccountWindow::Known(Some(account)))
    );

    // Logging out forgets them with the other answers.
    app.logout();
    assert_eq!(app.positions, PositionsState::default());
    assert_eq!(
        (
            app.positions.account_window(),
            app.positions.totals(&[]).drawdown.status
        ),
        (AccountWindow::Unknown, DrawdownStatus::Unknown)
    );
}

/// The account's risk plan of today (Shanghai) with its baseline taken a minute ago: CNY 600,000.00
/// of 1,200,000.00 (50%, set by the manager), 510,000.00 used; 600519 2,000 at the baseline, 2,800
/// now, levels 1,000 and 4,000, 1,600 sellable; 000002 never held, an upper level of 5,000 set by
/// the manager; A-shares enforced. USD 95,000.00 with 5,424.00 used, FX in shadow mode: EURUSD
/// 200,000 at the baseline, 250,000 now.
fn example_plan() -> RiskPlan {
    let today = shanghai_day(now_us()).unwrap();
    let mut held = symbol(Market::CnA, RiskMode::Enforce, "600519", 2_000, (1_000, 4_000), 2_800);
    held.sellable = Some(1_600);
    let set = kunlun_client::RiskPlanSymbol {
        upper_input: LevelBound::Qty { qty: 5_000 },
        source: SettingSource::Manager,
        set_us: now_us() as i64 - 3_600_000_000,
        ..symbol(Market::CnA, RiskMode::Enforce, "000002", 0, (0, 5_000), 0)
    };
    RiskPlan {
        header: RiskPlanHeader {
            day: RiskDay::from_yyyymmdd(today),
            ready: true,
            synced_us: now_us() as i64 - 60_000_000,
            version: 8,
        },
        markets: vec![
            market_item(Market::Fx, RiskMode::Shadow),
            market_item(Market::CnA, RiskMode::Enforce),
        ],
        pools: vec![
            pool(
                Ccy::CNY,
                &[Market::CnA],
                "1200000",
                LimitInput::Pct { bp: 5_000 },
                "600000",
                "510000",
            ),
            pool(Ccy::USD, &[Market::Fx], "95000", LimitInput::DEFAULT, "95000", "5424"),
        ],
        symbols: vec![
            set,
            held,
            symbol(
                Market::Fx,
                RiskMode::Shadow,
                "EURUSD",
                200_000,
                (100_000, 300_000),
                250_000,
            ),
        ],
    }
}

/// The background a frame drew in `fill`, if it did.
fn filled_with(out: &egui::FullOutput, fill: egui::Color32) -> Option<egui::Rect> {
    let mut shapes: Vec<&egui::Shape> = out.shapes.iter().map(|c| &c.shape).collect();
    while let Some(shape) = shapes.pop() {
        match shape {
            egui::Shape::Vec(v) => shapes.extend(v.iter()),
            egui::Shape::Rect(r) if r.fill == fill => return Some(r.rect),
            _ => {}
        }
    }
    None
}

#[test]
fn the_risk_tint_covers_its_columns_whole_whatever_their_cells() {
    // Lower levels only: every `当前水平` is `无`, centred and narrower than its header.
    let mut plan = example_plan();
    for s in &mut plan.symbols {
        s.upper = 0;
        s.upper_input = LevelBound::Qty { qty: 0 };
    }
    let mut r = rig(|s| {
        example_account(s);
        s.plan = PlanAnswer::Plan(plan);
    });
    let (app, ctx) = (&mut r.app, &r.ctx);
    app.tabs_height = 400.0;
    app.tab = Tab::Plan;
    let zh = texts(Lang::ZhCn);
    wait_until(app, "the risk plan", |a| a.positions.risk.plan().is_some());
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(3200.0, 1200.0));
    let mut out = None;
    for _ in 0..4 {
        out = Some(ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| app.frame(ctx),
        ));
    }
    let out = out.unwrap();
    let (texts, _) = drawn(&out);
    let levels: Vec<egui::Rect> = texts.iter().filter(|(t, _)| t == "无").map(|(_, r)| *r).collect();
    assert!(!levels.is_empty(), "{texts:?}");
    let tint = filled_with(&out, crate::theme::RISK_BG).expect("the risk columns' background");
    let (range, level) = (
        drawn_rect(&texts, zh.risk_col_range),
        drawn_rect(&texts, zh.risk_col_level),
    );
    assert!(
        levels.iter().all(|l| l.right() < level.right() - 5.0),
        "the 无 are narrower than their header"
    );
    // From the left of `库存要求` to past the right of `当前水平`, title, headers and rows.
    assert!(
        tint.left() <= range.left() && tint.right() >= level.right(),
        "the tint {tint:?} under {range:?} to {level:?}"
    );
    assert!(
        tint.right() < drawn_rect(&texts, zh.pos_col_target).left(),
        "and not into the targets' columns"
    );
    assert!(
        tint.top() <= drawn_rect(&texts, zh.risk_group).top() && levels.iter().all(|l| tint.bottom() >= l.bottom())
    );
}

#[test]
fn the_plan_tab_shows_the_risk_plan_beside_the_targets() {
    let mut r = rig(|s| {
        example_account(s);
        s.plan = PlanAnswer::Plan(example_plan());
    });
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);
    // By default the tabs are 250 tall: their titles sit about 250 above the bottom of the 1,200
    // high screen.
    let shown = settled_frame(ctx, app);
    let tab = shown
        .iter()
        .find(|(t, _)| t.starts_with("委托 ("))
        .map(|(_, r)| *r)
        .expect("the orders tab");
    assert!((930.0..990.0).contains(&tab.top()), "{tab:?}");
    // Every row in view: taller tabs.
    app.tabs_height = 360.0;
    // Asked for with the positions, targets and cash; the symbol only the plan names is subscribed.
    assert_eq!(gw.count("query plan"), 1);
    assert_eq!(
        app.positions
            .risk
            .plan()
            .map(|p| (p.header.version, p.pools.len(), p.symbols.len())),
        Some((8, 2, 3))
    );
    wait_until(app, "the plan's symbol's subscription", |_| {
        gw.market_requests() == ["sub 600519", "sub 000002"]
    });
    set_price(app, gw, "600519", 171_000);
    let zh = texts(Lang::ZhCn);

    // The funds tab: the limits per currency.
    app.tab = Tab::Funds;
    let shown = settled_frame(ctx, app);
    let has = |text: &str| shown.iter().any(|(t, _)| t == text);
    for text in [
        "资金",
        "币别",
        "额度",
        "已用",
        "剩余",
        "人民币",
        "600,000.00",
        "510,000.00",
        "90,000.00",
        "美元",
        "89,576.00",
    ] {
        assert!(has(text), "{text:?} in {shown:?}");
    }
    assert_numbers(&shown, zh.risk_limit, &["600,000.00", "95,000.00"]);
    // The day's start and the trial run are on hover only.
    assert!(
        !shown
            .iter()
            .any(|(t, _)| t.starts_with("换日 ") || t.contains("试运行"))
            && !has(zh.funds_empty),
        "{shown:?}"
    );

    // The plan tab: no summary, the two groups of columns titled, 600519 held, then 000002 and
    // EURUSD that only the plan names; its title counts the target of 600519 and the setting of
    // 000002.
    app.tab = Tab::Plan;
    let shown = settled_frame(ctx, app);
    let has = |text: &str| shown.iter().any(|(t, _)| t == text);
    for text in ["计划 (2)", "风控", "目标", "昨收价"] {
        assert!(has(text), "{text:?} in {shown:?}");
    }
    assert!(
        !has("币别") && !has("人民币") && !has("510,000.00") && !has(zh.pos_equity),
        "the limits are on the funds tab: {shown:?}"
    );
    // The day's start, the trial run and the notes of the groups are not drawn.
    assert!(
        !shown
            .iter()
            .any(|(t, _)| t.starts_with("换日 ") || t.contains("试运行") || t.contains("超过会被拒单")),
        "{shown:?}"
    );
    assert!(
        !has(zh.risk_waiting_sync) && !has(zh.risk_not_served) && !has("可买") && !has("可卖"),
        "{shown:?}"
    );
    assert_eq!(
        listed(&shown, &["600519", "000002", "EURUSD"]),
        ["600519", "000002", "EURUSD"]
    );
    // 600519: levels 10 and 40 lots, 2,800 now at (2,800 − 1,000) ÷ 3,000 = 60% of the range;
    // 4,000 − 2,800 = 12 lots to buy; 2,800 − 1,000 = 1,800 above the lower level, 1,600 sellable:
    // 16 lots. EURUSD in base units, 250,000 at 75% of 100,000 ~ 300,000.
    for (header, values) in [
        (zh.risk_col_range, ["10 ~ 40", "100,000 ~ 300,000"]),
        (zh.risk_col_level, ["60%", "75%"]),
    ] {
        assert_numbers(&shown, header, &values);
    }
    assert!(has("45%") && has("3,000,000.00"), "{shown:?}");
    // The groups: the risk title over the inventory range, the target title over the side, the risk
    // columns left of the target columns.
    let (risk, target) = (drawn_rect(&shown, "风控"), drawn_rect(&shown, "目标"));
    assert!(
        risk.bottom() <= drawn_rect(&shown, zh.risk_col_range).top()
            && (risk.left() - drawn_rect(&shown, zh.risk_col_range).left()).abs() < 40.0,
        "{shown:?}"
    );
    assert!(
        drawn_rect(&shown, zh.risk_col_level).right() < target.left()
            && target.left() <= drawn_rect(&shown, zh.pos_col_target).right(),
        "{shown:?}"
    );
    // The other tabs are as they were.
    app.tab = Tab::Positions;
    let shown = settled_frame(ctx, app);
    assert!(
        !shown
            .iter()
            .any(|(t, _)| t == zh.risk_col_range || t == "风控" || t == "000002"),
        "{shown:?}"
    );

    // The open window of 600519 checks an order against the plan, warning only: 5 lots at 1,710.00
    // are above the 90,000.00 left of the day's limit, and within the 12 lots that may be bought.
    app.open_ticket(TicketKind::Open, "600519", now_us());
    ticket_now(app).set_qty_text("5");
    let v = app.ticket.as_ref().unwrap().view();
    assert_eq!(
        (v.risk.iter().map(|w| risk_text(zh, *w)).collect::<Vec<_>>(), v.confirm),
        (vec!["超过当日剩余额度（剩余 90,000.00）".to_string()], Ok(()))
    );
    ticket_now(app).set_qty_text("13");
    assert_eq!(
        app.ticket.as_ref().unwrap().view().risk.len(),
        2,
        "above the upper level too"
    );
    assert!(self::shown(ctx, app).iter().any(|t| t == "超过库存上限（可买 12 手）"));
    app.ticket = None;

    // A failed query keeps the plan and says why; the next one brings it back.
    gw.set(|s| s.plan = PlanAnswer::Status(6000));
    sync_and_wait(app, gw, now_us() + REFRESH_PERIOD_US, 2);
    assert_eq!(gw.count("query plan"), 2);
    app.tab = Tab::Plan;
    let shown = settled_frame(ctx, app);
    let has = |text: &str| shown.iter().any(|(t, _)| t == text);
    assert!(
        has("风控服务暂不可用 (6000 service_not_ready)") && has(zh.risk_col_range),
        "{shown:?}"
    );
    app.tab = Tab::Funds;
    let shown = settled_frame(ctx, app);
    let has = |text: &str| shown.iter().any(|(t, _)| t == text);
    assert!(
        has("风控服务暂不可用 (6000 service_not_ready)") && has("600,000.00"),
        "{shown:?}"
    );

    // A plan of the day before: grey figures, waiting for the day's baseline; the order windows
    // check nothing against it.
    let mut yesterday = example_plan();
    yesterday.header.day = RiskDay::from_yyyymmdd(shanghai_day(now_us() - 86_400_000_000).unwrap());
    gw.set(|s| s.plan = PlanAnswer::Plan(yesterday));
    sync_and_wait(app, gw, now_us() + 2 * REFRESH_PERIOD_US, 3);
    assert!(app.positions.risk.waits_for_day(shanghai_day(now_us()).unwrap()));
    let shown = settled_frame(ctx, app);
    assert!(
        shown.iter().any(|(t, _)| t == "600,000.00") && !shown.iter().any(|(t, _)| t == zh.risk_waiting_sync),
        "grey figures, the wait on hover: {shown:?}"
    );
    app.open_ticket(TicketKind::Open, "600519", now_us());
    ticket_now(app).set_qty_text("13");
    assert!(app.ticket.as_ref().unwrap().view().risk.is_empty());
    app.ticket = None;

    // A server that stops providing risk control: the columns go.
    gw.set(|s| s.plan = PlanAnswer::NotServed);
    sync_and_wait(app, gw, now_us() + 3 * REFRESH_PERIOD_US, 4);
    let shown = settled_frame(ctx, app);
    let has = |text: &str| shown.iter().any(|(t, _)| t == text);
    assert!(
        has(zh.risk_not_served) && !has("币别") && !has("600,000.00") && !has(zh.funds_empty),
        "{shown:?}"
    );
    app.tab = Tab::Plan;
    let shown = settled_frame(ctx, app);
    let has = |text: &str| shown.iter().any(|(t, _)| t == text);
    assert!(
        has(zh.risk_not_served) && !has(zh.risk_col_range) && !has("000002") && has("计划 (1)"),
        "{shown:?}"
    );
}

#[test]
fn the_risk_plan_is_read_again_when_it_changes_or_refuses_an_order() {
    let mut r = rig(|s| {
        example_account(s);
        s.plan = PlanAnswer::Plan(example_plan());
        s.new_orders = OrderAnswer::Refuse(
            5016,
            "risk: above_upper market=cna symbol=600519 qty=2800 working=0 order=1300 upper=4000",
        );
    });
    let (app, gw) = (&mut r.app, &r.gw);
    let zh = texts(Lang::ZhCn);
    assert_eq!(gw.count("query plan"), 1);
    let idle = |app: &TradingApp| {
        !app.refresh.in_flight(RefreshKind::Plan) && app.refresh.next_wake(now_us()).is_some_and(|w| w > 0)
    };
    assert!(idle(app));

    // The plan changed (a manager set a new level): read again at once, not listed as a notice.
    let mut changed = example_plan();
    changed.header.version = 9;
    changed.symbols[1].upper = 5_000;
    gw.set(|s| s.plan = PlanAnswer::Plan(changed.clone()));
    let unread = app.notices.unread();
    let day = RiskDay::from_yyyymmdd(shanghai_day(now_us()).unwrap()).unwrap();
    gw.push(Downstream::Notification(
        RiskChanged { day, version: 9 }.notification(1),
    ));
    wait_until(app, "the plan due", |a| a.refresh.next_wake(now_us()) == Some(0));
    assert_eq!(app.notices.unread(), unread);
    assert!(
        !app.notices
            .newest_first()
            .any(|n| matches!(n.kind, NoticeKind::Server { kind: 6, .. })),
        "not listed"
    );
    let _ = app.sync_positions(now_us());
    wait_until(app, "the plan read again", |a| {
        gw.count("query plan") == 2 && a.positions.risk.plan().is_some_and(|p| p.header.version == 9)
    });
    assert_eq!(
        (gw.count("query positions"), gw.count("query targets")),
        (1, 1),
        "the plan alone"
    );
    // A notification of kind 6 whose text cannot be read is a signal all the same.
    gw.push(Downstream::Notification(kunlun_client::Notification {
        text: "risk plan changed".into(),
        ..day_changed(day)
    }));
    wait_until(app, "the plan due again", |a| a.refresh.next_wake(now_us()) == Some(0));
    let _ = app.sync_positions(now_us());
    wait_until(app, "the third plan", |a| gw.count("query plan") == 3 && idle(a));

    // An order refused by risk control: the notice names the figures, and the plan is read again.
    app.send_order(NewOrderRequest::limit(
        Market::CnA,
        "600519",
        Side::Buy,
        px(171_000),
        1_300,
    ));
    wait_until(app, "the refusal", |a| {
        a.orders
            .find(REFUSED_ORDER_ID)
            .is_some_and(|o| o.status == OrdStatus::Rejected)
    });
    let notice = app.notices.newest_first().next().unwrap();
    assert!(
        matches!(notice.kind, NoticeKind::OrderRejected { code: 5016 }),
        "{:?}",
        notice.kind
    );
    assert_eq!(
        message(zh, Lang::ZhCn, notice).0,
        "委托被拒绝：[5016] 超过库存上限（600519）：上限 4,000 股，目前 2,800 股，在途买入 0 股，本单 1,300 股"
    );
    assert_eq!(app.refresh.next_wake(now_us()), Some(0));
    let _ = app.sync_positions(now_us());
    wait_until(app, "the plan after the refusal", |a| {
        gw.count("query plan") == 4 && idle(a)
    });
    // A `Reject` of risk control does the same; any other rejection does not.
    gw.push(Downstream::Reject(Reject::new(
        RejectCode::RiskDayLimit,
        MsgType::NewOrder,
        0,
        "risk: day_limit ccy=CNY market=cna used=510000.00 limit=600000.00 order=222300.00",
    )));
    wait_until(app, "the plan due after the reject", |a| {
        a.refresh.next_wake(now_us()) == Some(0)
    });
    let notice = app.notices.newest_first().next().unwrap();
    assert_eq!(
        message(zh, Lang::ZhCn, notice).0,
        "请求被拒绝 / 新委托：[5015] 超过当日交易额度（CNY）：额度 600,000.00，已用 510,000.00，本单 222,300.00"
    );
    let _ = app.sync_positions(now_us());
    wait_until(app, "the plan after the reject", |a| {
        gw.count("query plan") == 5 && idle(a)
    });
    gw.set(|s| s.new_orders = OrderAnswer::Reject(5010));
    app.send_order(NewOrderRequest::limit(
        Market::CnA,
        "600519",
        Side::Buy,
        px(171_000),
        100,
    ));
    wait_until(app, "the other refusal", |a| {
        a.notices
            .newest_first()
            .next()
            .is_some_and(|n| matches!(n.kind, NoticeKind::OrderRejected { code: 5010 }))
    });
    assert!(idle(app), "5010 is no refusal of the risk plan's");
}

/// A notification of kind 6 of `day`.
fn day_changed(day: RiskDay) -> kunlun_client::Notification {
    RiskChanged { day, version: 1 }.notification(1)
}

/// Types `text` into the field of the window that shows `field` (its text, or its hint while
/// empty), drawn above the tabs.
fn type_into(ctx: &egui::Context, app: &mut TradingApp, field: &str, text: &str) {
    let texts = run_frame(ctx, app, vec![]);
    let pos = texts
        .iter()
        .rev()
        .find(|(t, _)| t == field)
        .map(|(_, r)| r.center())
        .unwrap_or_else(|| panic!("{field:?} is not drawn: {texts:?}"));
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    run_frame(ctx, app, vec![egui::Event::PointerMoved(pos)]);
    run_frame(ctx, app, vec![button(true)]);
    run_frame(ctx, app, vec![button(false)]);
    run_frame(ctx, app, vec![egui::Event::Text(text.into())]);
}

#[test]
fn add_target_starts_with_the_forms_symbol_and_subscribes_the_dialogs_while_open() {
    let mut r = rig(example_account);
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);
    set_price(app, gw, "600519", 171_000);
    follow_symbol(app, "600000");
    wait_until(app, "the form's subscription", |_| {
        gw.market_requests() == ["sub 600519", "sub 600000"]
    });

    // ＋目标 opens a new target with the form's symbol, subscribed already.
    app.tab = Tab::Plan;
    let texts = click(ctx, app, "＋目标");
    let d = app.target_dialog.as_ref().expect("the dialog of a new target");
    assert_eq!(
        (d.code(), d.symbol(), d.base_rev(), d.has_target()),
        (Some("600000"), Some("600000"), 0, false)
    );
    assert!(texts.iter().any(|t| t == "目标 600000"), "{texts:?}");
    assert_eq!(app.subs.dialog(), Some("600000"));
    settle(app);
    assert_eq!(
        gw.market_requests(),
        ["sub 600519", "sub 600000"],
        "the form's symbol is not asked for again"
    );

    // Another symbol: subscribed while the dialog names it; the preview has its mark.
    let positions = &app.positions;
    app.target_dialog
        .as_mut()
        .unwrap()
        .set_code("300750".into(), |s| positions.target_of(Market::CnA, s).cloned());
    app.target_dialog.as_mut().unwrap().amount_text = "200,000".into();
    run_frame(ctx, app, vec![]);
    wait_until(app, "the dialog's symbol's mark", |a| {
        a.live.get(Market::CnA, "300750").is_some()
    });
    assert_eq!(gw.market_requests(), ["sub 600519", "sub 600000", "sub 300750"]);
    assert_eq!(
        app.dialog_inputs("300750", Side::Buy, now_us()).0.latest,
        Some(px(171_200))
    );
    let texts = shown(ctx, app);
    for line in ["目标 300750", "2 手  预估成交额 342,400.00"] {
        assert!(texts.iter().any(|t| t == line), "{line:?} in {texts:?}");
    }

    // Closing the dialog releases it; the form's symbol and the position's stay.
    click(ctx, app, "取消");
    assert!(app.target_dialog.is_none());
    wait_until(app, "the dialog's unsubscribe", |_| gw.market_requests().len() == 4);
    assert_eq!(gw.market_requests()[3], "unsub 300750");
    assert!(app.subs.is_sent("600000") && app.subs.is_sent("600519") && app.subs.dialog().is_none());
    assert_eq!(app.market.symbol(), Some("600000"));
    // A row's 计 subscribes nothing new: its symbol is the position's.
    app.tab = Tab::Positions;
    click(ctx, app, "计");
    assert_eq!(app.target_dialog.as_ref().and_then(|d| d.symbol()), Some("600519"));
    settle(app);
    assert_eq!(gw.market_requests().len(), 4);
}

#[test]
fn a_new_target_is_typed_checked_and_saved_before_its_mark_comes() {
    // The gateway keeps one symbol per connection: the position's. The dialog's symbol is refused
    // and gets no mark.
    let mut r = rig(|s| {
        example_account(s);
        s.sub_limit = 1;
    });
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);
    set_price(app, gw, "600519", 171_000);

    // ＋目标 without a symbol in the order form: the code field is empty, saving is off.
    app.tab = Tab::Plan;
    click(ctx, app, "＋目标");
    let d = app.target_dialog.as_ref().expect("the dialog of a new target");
    assert_eq!((d.code(), d.symbol()), (Some(""), None));
    assert_eq!(d.blocked(ChangeKind::Save, true), Some(Blocked::NoCode));

    // Five digits are no A-share symbol: said under the field, nothing can be sent.
    type_into(ctx, app, "600519", "30075");
    let texts = shown(ctx, app);
    assert_eq!(app.target_dialog.as_ref().unwrap().code(), Some("30075"));
    assert!(
        texts.iter().any(|t| t == "须为 6 位 A 股代码") && texts.iter().any(|t| t == "目标"),
        "{texts:?}"
    );
    app.target_dialog.as_mut().unwrap().amount_text = "200,000".into();
    assert_eq!(
        app.target_dialog.as_ref().unwrap().blocked(ChangeKind::Save, true),
        Some(Blocked::NotAShare)
    );
    app.send_target_change(ChangeKind::Save, now_us());
    settle(app);
    assert!(
        app.target_dialog.is_some() && !gw.seen().iter().any(|s| s.starts_with("target ")),
        "{:?}",
        gw.seen()
    );

    // The sixth digit, typed into the field that kept the focus, names 300750: the title says so
    // and the quantity waits for the mark.
    run_frame(ctx, app, vec![egui::Event::Text("0".into())]);
    let texts = shown(ctx, app);
    assert_eq!(app.target_dialog.as_ref().unwrap().symbol(), Some("300750"));
    for line in ["目标 300750", "等待标价"] {
        assert!(texts.iter().any(|t| t == line), "{line:?} in {texts:?}");
    }
    assert!(!texts.iter().any(|t| t == "须为 6 位 A 股代码"), "{texts:?}");
    assert_eq!(app.dialog_inputs("300750", Side::Buy, now_us()).0.latest, None);

    // Saved all the same, on version 0; the plan tab lists the new target.
    click(ctx, app, "保存");
    wait_until(app, "the saved target", |a| a.target_dialog.is_none());
    assert_eq!(gw.count("target set 300750 buy 20000000 base_rev=0"), 1);
    let row = app.positions.target_of(Market::CnA, "300750").unwrap();
    assert_eq!((row.rev, row.side, row.amount), (1, Some(Side::Buy), amt("200000")));
    let shown = settled_frame(ctx, app);
    assert_eq!(listed(&shown, &["600519", "300750"]), ["600519", "300750"]);
    assert!(shown.iter().any(|(t, _)| t == "计划 (2)"), "{shown:?}");
}

/// The notices about tasks, oldest first: what happened and to which task.
fn task_notices(app: &TradingApp) -> Vec<(TaskNoticeKind, u64)> {
    let mut out: Vec<(TaskNoticeKind, u64)> = app
        .notices
        .newest_first()
        .filter_map(|n| match &n.kind {
            NoticeKind::Task(t) => Some((t.kind, t.task_id)),
            _ => None,
        })
        .collect();
    out.reverse();
    out
}

/// Tells `app` that the tasks changed (notification kind 7), sends the query this makes due and
/// waits for the fake to have seen `count` tasks queries in all and for the answer.
fn tasks_changed(app: &mut TradingApp, gw: &FakeGateway, count: usize) {
    gw.push(Downstream::Notification(
        TaskChanged {
            generation: count as u64,
            ids: vec![12],
        }
        .notification(1),
    ));
    wait_until(app, "the tasks due", |a| a.refresh.next_wake(now_us()) == Some(0));
    let _ = app.sync_positions(now_us());
    wait_until(app, "the tasks read again", |a| {
        gw.count("query tasks") == count && !a.refresh.in_flight(RefreshKind::Tasks)
    });
}

/// A day in microseconds.
const DAY_US: i64 = 86_400_000_000;

#[test]
fn the_tasks_tab_stays_open_when_the_forms_are_filled_from_elsewhere() {
    let mut r = rig(|s| {
        example_account(s);
        s.tasks = TaskAnswer::Tasks(task_list(vec![building(12)]));
    });
    let (app, ctx) = (&mut r.app, &r.ctx);
    assert_eq!(
        (app.side_tab, app.trade_hint, app.tasks.open_count()),
        (SideTab::Trade, false, 1)
    );
    // On 交易 a fill from elsewhere marks nothing.
    app.pick_symbol("600519".into());
    assert!(!app.trade_hint);

    // A symbol clicked in a table, or a task's symbol, while 任务 is open: the symbol is written,
    // the tab stays, 交易 carries its dot.
    app.set_side_tab(SideTab::Tasks);
    app.pick_symbol("000001".into());
    assert_eq!(
        (app.side_tab, app.trade_hint, app.order_form.symbol.as_str()),
        (SideTab::Tasks, true, "000001")
    );
    let zh = texts(Lang::ZhCn);
    let drawn = shown(ctx, app);
    let has = |texts: &[String], text: &str| texts.iter().any(|t| t == text);
    assert!(
        has(&drawn, "•") && has(&drawn, zh.side_trade) && has(&drawn, "任务 (1)"),
        "{drawn:?}"
    );
    assert!(
        has(&drawn, "贵州茅台 (600519)") && !has(&drawn, zh.order_submit),
        "the tasks, not the forms: {drawn:?}"
    );
    // Each goal reads 目标, 今日, 当前 and 剩余; the note sits under the name without a label.
    for row in [zh.task_col_goal, zh.task_col_today, zh.task_col_now, zh.task_col_left] {
        assert!(has(&drawn, row), "{row}: {drawn:?}");
    }
    assert!(has(&drawn, "分三天建仓，避开午盘"), "{drawn:?}");
    let drawn = click(ctx, app, "贵州茅台 (600519)");
    assert_eq!(
        (app.side_tab, app.trade_hint, app.order_form.symbol.as_str()),
        (SideTab::Tasks, true, "600519"),
        "{drawn:?}"
    );
    // Opening 交易 takes the dot away and shows the forms as they were filled.
    app.set_side_tab(SideTab::Trade);
    assert!(!app.trade_hint);
    let drawn = shown(ctx, app);
    assert!(
        !has(&drawn, "•") && has(&drawn, zh.order_submit) && has(&drawn, "600519"),
        "{drawn:?}"
    );

    // A right click on the chart opens 交易 with the price written.
    app.set_side_tab(SideTab::Tasks);
    app.fill_form_price(px(170_500));
    assert_eq!(
        (app.side_tab, app.trade_hint, app.order_form.price.as_str()),
        (SideTab::Trade, false, "1705.00")
    );
    // So does a ClOrdID clicked in the order list (or its 改).
    app.set_side_tab(SideTab::Tasks);
    app.select_order(SNAPSHOT_CL);
    assert_eq!(
        (app.side_tab, app.trade_hint, app.cancel_form.target_client_order_id()),
        (SideTab::Trade, false, Ok(SNAPSHOT_CL))
    );

    // Both tabs draw in both languages.
    for lang in [Lang::En, Lang::ZhCn] {
        for tab in [SideTab::Trade, SideTab::Tasks] {
            app.lang = lang;
            app.side_tab = tab;
            let out = ctx.run(egui::RawInput::default(), |ctx| app.frame(ctx));
            assert!(!out.shapes.is_empty());
        }
    }
}

#[test]
fn the_tasks_are_read_again_when_they_change_and_new_and_finished_ones_are_notified() {
    let first = TaskEntry {
        symbol: "300750".into(),
        symbol_name: Some("宁德时代".into()),
        ..building(12)
    };
    let mut r = rig(|s| {
        example_account(s);
        s.tasks = TaskAnswer::Tasks(task_list(vec![first.clone()]));
    });
    let (app, gw) = (&mut r.app, &r.gw);
    let zh = texts(Lang::ZhCn);
    assert_eq!(gw.count("query tasks"), 1, "read with the positions at the login");
    assert_eq!(app.tasks.open_count(), 1);
    assert!(
        task_notices(app).is_empty() && !app.tasks.alert(),
        "the first list tells nothing"
    );
    // The task's symbol shares the subscriptions.
    wait_until(app, "the task's symbol subscribed", |a| a.subs.is_sent("300750"));

    // A task assigned: read again at once on notification 7, which is not listed; one notice.
    let assigned = reducing(20, "2026-11-20", TaskStatus::InProgress, None);
    gw.set(|s| s.tasks = TaskAnswer::Tasks(task_list(vec![first.clone(), assigned.clone()])));
    let unread = app.notices.unread();
    tasks_changed(app, gw, 2);
    assert!(
        !app.notices
            .newest_first()
            .any(|n| matches!(n.kind, NoticeKind::Server { kind: 7, .. })),
        "not listed"
    );
    assert_eq!(task_notices(app), [(TaskNoticeKind::Assigned, 20)]);
    assert_eq!(app.notices.unread(), unread + 1);
    assert_eq!(
        message(zh, Lang::ZhCn, app.notices.newest_first().next().unwrap()).0,
        "新任务：000001"
    );
    assert!(app.tasks.alert(), "the tab's title takes the warning colour");
    assert_eq!(app.tasks.open_count(), 2);

    // With the tab open, a changed note of the other task: read again, no notice, no alert.
    app.set_side_tab(SideTab::Tasks);
    assert!(!app.tasks.alert());
    let noted = TaskEntry {
        rev: 2,
        changed: vec![kunlun_client::TaskField::Note],
        note: Some("改说明".into()),
        ..first.clone()
    };
    gw.set(|s| s.tasks = TaskAnswer::Tasks(task_list(vec![noted.clone(), assigned.clone()])));
    tasks_changed(app, gw, 3);
    assert_eq!(task_notices(app).len(), 1);
    assert!(!app.tasks.alert());
    assert_eq!(app.tasks.tasks().and_then(|t| t.entry(12)).map(|e| e.rev), Some(2));

    // Task 20 achieved: one notice; it moves to the finished ones.
    let achieved = TaskEntry {
        status: TaskStatus::Achieved,
        ended_us: Some(now_us() as i64),
        ..assigned
    };
    gw.set(|s| s.tasks = TaskAnswer::Tasks(task_list(vec![noted.clone(), achieved])));
    tasks_changed(app, gw, 4);
    assert_eq!(
        task_notices(app),
        [
            (TaskNoticeKind::Assigned, 20),
            (TaskNoticeKind::Ended(TaskStatus::Achieved), 20)
        ]
    );
    assert_eq!(
        message(zh, Lang::ZhCn, app.notices.newest_first().next().unwrap()).0,
        "任务达成：000001"
    );
    assert_eq!((app.tasks.open_count(), app.tasks.closed(now_us()).len()), (1, 1));

    // A notification of kind 7 whose text cannot be read is a signal all the same.
    gw.push(Downstream::Notification(kunlun_client::Notification {
        kind: 7,
        market: None,
        ts_ms: 1,
        text: "tasks changed".into(),
    }));
    wait_until(app, "the tasks due again", |a| a.refresh.next_wake(now_us()) == Some(0));
    let _ = app.sync_positions(now_us());
    wait_until(app, "the fifth tasks query", |a| {
        gw.count("query tasks") == 5 && !a.refresh.in_flight(RefreshKind::Tasks)
    });
    assert_eq!(task_notices(app).len(), 2, "the same list tells nothing");

    // A fill reads the positions again, not the tasks; the regular refresh reads both.
    let before = now_us();
    let mut er = fix_report(ORDER_ID, ORDER_CL, None, ExecType::Trade, OrdStatus::Filled, 700);
    (er.last_qty, er.last_px, er.cum_qty, er.leaves_qty, er.avg_px) = (1_000, er.price, 1_000, 0, er.price);
    let fix = Bytes::from(encode_exec_report(
        &er,
        &Header::for_market(Market::Fx, "KUNLUN-ORD", 700, false, T0),
    ));
    gw.push(Downstream::ExecReport(ExecReport {
        reply_seq: 700,
        full_account: ACCOUNT.parse().unwrap(),
        fix,
    }));
    wait_until(app, "the fill", |a| {
        a.reports.page(&Default::default(), 0).matching == 1
    });
    sync_and_wait(app, gw, before + TRADE_FIRST_US + 1_000_000, 2);
    assert_eq!(gw.count("query tasks"), 5);
    sync_and_wait(app, gw, before + REFRESH_PERIOD_US, 3);
    wait_until(app, "the tasks with the regular refresh", |a| {
        gw.count("query tasks") == 6 && !a.refresh.in_flight(RefreshKind::Tasks)
    });
}

#[test]
fn tasks_not_provided_failed_or_finished_long_ago_and_the_logout() {
    let mut r = rig(example_account);
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);
    let zh = texts(Lang::ZhCn);
    let has = |texts: &[String], text: &str| texts.iter().any(|t| t == text);
    // 4004: tasks are not available, which is not "no tasks".
    assert!(!app.tasks.served() && app.tasks.tasks().is_none() && app.tasks.failure().is_none());
    app.set_side_tab(SideTab::Tasks);
    let drawn = shown(ctx, app);
    assert!(
        has(&drawn, zh.task_off) && !has(&drawn, zh.task_empty) && has(&drawn, zh.side_tasks),
        "{drawn:?}"
    );

    // Provided again, without tasks.
    gw.set(|s| s.tasks = TaskAnswer::Tasks(task_list(vec![])));
    tasks_changed(app, gw, 2);
    assert!(app.tasks.served() && app.tasks.open_count() == 0);
    let drawn = shown(ctx, app);
    assert!(has(&drawn, zh.task_empty) && !has(&drawn, zh.task_off), "{drawn:?}");

    // Finished tasks stay listed for seven days after they ended.
    let now = now_us() as i64;
    let list = task_list(vec![
        building(12),
        reducing(16, "2026-11-10", TaskStatus::Missed, Some(now - DAY_US)),
        reducing(17, "2026-11-02", TaskStatus::Achieved, Some(now - 8 * DAY_US)),
    ]);
    gw.set(|s| s.tasks = TaskAnswer::Tasks(list));
    tasks_changed(app, gw, 3);
    assert_eq!(
        app.tasks.closed(now_us()).iter().map(|e| e.task_id).collect::<Vec<_>>(),
        [16],
        "one that ended eight days ago is gone"
    );
    let drawn = shown(ctx, app);
    assert!(
        has(&drawn, "贵州茅台 (600519)") && has(&drawn, "已结束（7 天内）") && has(&drawn, "任务 (1)"),
        "{drawn:?}"
    );

    // A failure keeps the list and says why.
    gw.set(|s| s.tasks = TaskAnswer::Status(6003));
    tasks_changed(app, gw, 4);
    assert_eq!(
        (app.tasks.failure(), app.tasks.tasks().map(|t| t.entries.len())),
        (Some(TaskFailure::Status(6003)), Some(3))
    );
    let drawn = shown(ctx, app);
    assert!(
        has(&drawn, "任务服务暂不可用 (6003 downstream_unavailable)") && has(&drawn, "贵州茅台 (600519)"),
        "{drawn:?}"
    );
    // Unanswered: dropped after 15 s and named; the list stays.
    gw.set(|s| s.tasks = TaskAnswer::Hold);
    gw.push(Downstream::Notification(
        TaskChanged {
            generation: 9,
            ids: vec![],
        }
        .notification(1),
    ));
    wait_until(app, "the tasks due", |a| a.refresh.next_wake(now_us()) == Some(0));
    let at = now_us();
    let _ = app.sync_positions(at);
    wait_until(app, "the held tasks query", |_| gw.count("query tasks") == 5);
    assert!(app.refresh.in_flight(RefreshKind::Tasks));
    let _ = app.sync_positions(at + QUERY_TIMEOUT_US);
    assert!(!app.refresh.in_flight(RefreshKind::Tasks));
    assert_eq!(
        (app.tasks.failure(), app.tasks.open_count()),
        (Some(TaskFailure::TimedOut), 1)
    );

    // The logout opens 交易 again without its dot and forgets the tasks.
    app.trade_hint = true;
    app.logout();
    assert_eq!((app.side_tab, app.trade_hint), (SideTab::Trade, false));
    assert_eq!(app.tasks, TaskState::default());
}

/// Today in Shanghai (`YYYYMMDD`).
fn shanghai_today() -> u32 {
    kunlun_client::shanghai_day_number(now_us() as i64)
}

/// Runs the instrument master's schedule until the fake has seen `requests` requests of it and no
/// reading runs any more.
fn instruments_read(app: &mut TradingApp, gw: &FakeGateway, requests: usize) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        app.poll_login();
        app.poll_instruments();
        app.drain_events();
        let _ = app.sync_instruments(now_us());
        if gw.instrument_requests().len() >= requests && app.instrument_load.is_none() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out reading the instrument master: {:?}",
            gw.instrument_requests()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Gives the app a moment with its schedule running, then checks the fake saw `requests` requests
/// of the instrument master.
fn no_more_instrument_requests(app: &mut TradingApp, gw: &FakeGateway, requests: usize) {
    let until = Instant::now() + Duration::from_millis(200);
    while Instant::now() < until {
        app.poll_instruments();
        app.drain_events();
        let _ = app.sync_instruments(now_us());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        gw.instrument_requests().len(),
        requests,
        "{:?}",
        gw.instrument_requests()
    );
}

/// The market notice of version `rev` of `day` of the instrument master.
fn instruments_published(day: u32, rev: u32) -> Downstream {
    let head = kunlun_client::InstrumentsHead {
        market: 2,
        trading_day: day,
        rev,
        phase: kunlun_client::InstrumentPhase::Confirmed,
        rows: 8,
        published_us: 1,
        limit_computed: 0,
        mismatch: 0,
    };
    Downstream::MarketNotice(head.market_notice())
}

/// The fake's master: the instrument model's realistic names.
fn instrument_items() -> Vec<InstrumentItem> {
    let mut items = crate::model::instruments::tests::items();
    items.sort_by(|a, b| a.symbol.cmp(&b.symbol));
    items
}

#[test]
fn a_server_without_the_instrument_master_shows_codes_and_no_notification() {
    let gw = start_gateway();
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    let ctx = egui::Context::default();
    let mut app = TradingApp::new(
        &ctx,
        uncached(AppConfig::for_test(|_| None, dir.path())),
        Default::default(),
        None,
    );
    app.lang = Lang::ZhCn;
    assert_eq!(app.sync_instruments(now_us()), None, "nothing is read before the login");
    log_in(&mut app, &gw, &ca_file);

    // The head is rejected with 4004: the window says so, lists no notification and reads no more.
    instruments_read(&mut app, &gw, 1);
    assert!(app.instruments.not_served() && app.instruments.set().is_none());
    assert_eq!(gw.instrument_requests(), ["instruments day=0 rev=0 cursor= limit=1"]);
    assert!(
        app.notices
            .newest_first()
            .all(|n| !matches!(n.kind, NoticeKind::Reject { .. })),
        "the 4004 is no notification"
    );
    let line = instrument_line(
        texts(Lang::ZhCn),
        Lang::ZhCn,
        &app.instruments,
        false,
        shanghai_today(),
        &app.cfg.tz,
    )
    .unwrap();
    assert_eq!(line.text, "服务器未提供商品档");
    assert_eq!(
        app.sync_instruments(now_us() + 86_400_000_000),
        None,
        "not even at the next 08:10"
    );
    gw.push(instruments_published(shanghai_today(), 1));
    no_more_instrument_requests(&mut app, &gw, 1);

    // Everything else works as before, with codes alone.
    assert_eq!(app.instruments.label("600519"), "600519");
    app.tab = Tab::Orders;
    let shown = settled_frame(&ctx, &mut app);
    let order = drawn_rect(&shown, "600519");
    assert!(
        shown.iter().any(|(t, r)| t == "商品" && r.bottom() <= order.top()),
        "the column is headed 商品: {shown:?}"
    );
    assert!(
        shown.iter().any(|(t, _)| t == "服务器未提供商品档"),
        "the status bar says so"
    );
    no_more_instrument_requests(&mut app, &gw, 1);
    // The status bar names the account, not the server: its address is on the hover of the light
    // before the round trip, which is coloured as the session stands.
    assert!(shown.iter().any(|(t, _)| t == &format!("账户: {ACCOUNT}")), "{shown:?}");
    assert!(
        !shown
            .iter()
            .any(|(t, _)| t.contains(&gw.addr) || t.starts_with("服务器：")),
        "{shown:?}"
    );
    let s = app.session().unwrap();
    let want = crate::ui::status_bar::link_light(texts(Lang::ZhCn), Lang::ZhCn, s.state(), s.last_rtt(), &s.addr);
    assert!(want.hover.contains(&format!("服务器：{}", gw.addr)), "{}", want.hover);
    assert_eq!(lights(&ctx, &mut app), [want.color]);

    // A reconnect may reach a gateway that provides it: the head is asked for again.
    gw.drop_connections();
    instruments_read(&mut app, &gw, 2);
    assert!(app.instruments.not_served());
    app.logout();
    assert!(!app.instruments.not_served() && app.instrument_schedule.next_wake(now_us()).is_none());
    assert_eq!(lights(&ctx, &mut app), [], "no light without a session");
}

/// The fills of the connection lights one frame of `app` drew.
fn lights(ctx: &egui::Context, app: &mut TradingApp) -> Vec<egui::Color32> {
    fn walk(shape: &egui::Shape, fills: &mut Vec<egui::Color32>) {
        match shape {
            egui::Shape::Circle(c) if c.radius == crate::ui::status_bar::LIGHT_RADIUS => fills.push(c.fill),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, fills)),
            _ => {}
        }
    }
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(3200.0, 1200.0));
    let out = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| app.frame(ctx),
    );
    let mut fills = Vec::new();
    out.shapes.iter().for_each(|c| walk(&c.shape, &mut fills));
    fills
}

#[test]
fn the_instrument_master_names_the_symbols_and_is_read_again_for_a_new_version() {
    let day = shanghai_today();
    let mut r = rig(|s| {
        example_account(s);
        s.instruments = InstrumentsAnswer::Master(FakeMaster::ready(day, 1, instrument_items()));
    });
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);

    // The head, then the whole master in pages held to its revision.
    instruments_read(app, gw, 4);
    assert_eq!(
        gw.instrument_requests(),
        [
            "instruments day=0 rev=0 cursor= limit=1".to_string(),
            "instruments day=0 rev=0 cursor= limit=0".to_string(),
            format!("instruments day={day} rev=1 cursor=300750 limit=0"),
            format!("instruments day={day} rev=1 cursor=600001 limit=0"),
        ]
    );
    assert_eq!(
        (app.instruments.held(), app.instruments.set().map(|s| s.len())),
        (Some((day, 1)), Some(8))
    );
    assert!(app.instruments.prices_current(day));
    let line = instrument_line(texts(Lang::ZhCn), Lang::ZhCn, &app.instruments, false, day, &app.cfg.tz).unwrap();
    assert_eq!((line.text.as_str(), line.color), ("8 个商品 (最新)", None));

    // `名称 (代码)` under `商品`: the orders, positions and plan tables; codes stay the keys.
    for tab in [Tab::Orders, Tab::Positions, Tab::Plan] {
        app.tab = tab;
        let shown = settled_frame(ctx, app);
        let at = drawn_rect(&shown, "贵州茅台 (600519)");
        assert!(
            shown.iter().any(|(t, r)| t == "商品" && r.bottom() <= at.top()),
            "{tab:?}: {shown:?}"
        );
        assert!(
            !shown.iter().any(|(t, _)| t == "600519"),
            "{tab:?}: the code alone is gone"
        );
    }
    // A click on it puts the code into the order form.
    app.tab = Tab::Orders;
    click(ctx, app, "贵州茅台 (600519)");
    assert_eq!(app.order_form.symbol, "600519");
    // The chart's title names it too.
    follow_symbol(app, "600519");
    assert!(chart_title(texts(Lang::En), Lang::En, &app.chart, &app.instruments).starts_with("贵州茅台 (600519) 20"));

    // A notice of the version held reads nothing; a new version is read at once.
    gw.push(instruments_published(day, 1));
    no_more_instrument_requests(app, gw, 4);
    let mut renamed = instrument_items();
    renamed
        .iter_mut()
        .filter(|i| i.symbol == "600519")
        .for_each(|i| i.name = "XD贵州茅".into());
    gw.set(|s| s.instruments = InstrumentsAnswer::Master(FakeMaster::ready(day, 2, renamed)));
    gw.push(instruments_published(day, 2));
    instruments_read(app, gw, 8);
    assert_eq!(app.instruments.held(), Some((day, 2)));
    assert_eq!(app.instruments.label("600519"), "XD贵州茅 (600519)");

    // Logging out keeps it for the next login to the same server, whatever its account; another
    // server starts without it.
    app.logout();
    assert!(app.instruments.set().is_some() && app.instrument_load.is_none());
    assert_eq!(app.instruments.label("600519"), "XD贵州茅 (600519)");
    let same = app.cfg.connection.addr.clone();
    app.keep_market_data_for(&same);
    assert_eq!(app.instruments.held(), Some((day, 2)));
    app.keep_market_data_for("10.0.0.1:8888");
    assert!(app.instruments.set().is_none());
    assert_eq!(app.instruments.label("600519"), "600519");
}

/// The master saved in `file` once `done` with it, waiting for the thread that saves it.
fn kept_master(
    file: &std::path::Path,
    done: impl Fn(&crate::model::instrument_store::SavedMaster) -> bool,
) -> crate::model::instrument_store::SavedMaster {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(Some(l)) = crate::model::instrument_store::load(file) {
            if done(&l.master) {
                return l.master;
            }
        }
        assert!(Instant::now() < deadline, "timed out waiting for {}", file.display());
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn the_codes_and_names_kept_on_this_computer_serve_the_next_run_until_the_servers_master_is_read() {
    use crate::model::instrument_store;

    let day = shanghai_today();
    let gw = start_gateway();
    let first = crate::model::instruments::tests::classified(instrument_items());
    gw.set(|s| s.instruments = InstrumentsAnswer::Master(FakeMaster::ready(day, 1, first)));
    let industry = |app: &TradingApp| {
        let set = app.instruments.set()?;
        set.get("600519")?.industry.clone()
    };
    let distillery = Some("食品饮料·白酒".to_string());
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    let file = instrument_store::file_in(dir.path());
    let ctx = egui::Context::default();
    let start = || {
        let mut app = TradingApp::new(
            &ctx,
            uncached(AppConfig::for_test(|_| None, dir.path())),
            Default::default(),
            None,
        )
        .with_instrument_file(Some(file.clone()));
        app.lang = Lang::ZhCn;
        app
    };
    let status = |app: &TradingApp| {
        instrument_line(texts(Lang::ZhCn), Lang::ZhCn, &app.instruments, false, day, &app.cfg.tz).map(|l| l.text)
    };

    // A first run: no file, so codes alone until the master is read; then its codes and names
    // are saved.
    let mut app = start();
    log_in(&mut app, &gw, &ca_file);
    assert_eq!(
        (app.instruments.set().is_none(), app.instruments.label("600519")),
        (true, "600519".to_string())
    );
    instruments_read(&mut app, &gw, 4);
    assert_eq!(app.instruments.held(), Some((day, 1)));
    let kept = kept_master(&file, |m| m.rev == 1);
    assert_eq!((kept.trading_day, kept.len()), (day, 8));
    app.logout();
    drop(app);

    // The next run: the names show at the login, before any reading, the status bar says they
    // are the ones kept here, and no price of theirs is used.
    let mut renamed = instrument_items();
    renamed
        .iter_mut()
        .filter(|i| i.symbol == "600519")
        .for_each(|i| i.name = "XD贵州茅".into());
    gw.set(|s| s.instruments = InstrumentsAnswer::Master(FakeMaster::ready(day, 2, renamed)));
    let mut app = start();
    log_in(&mut app, &gw, &ca_file);
    assert!(
        app.instruments.saved_us().is_some() && app.instrument_load.is_none(),
        "nothing read yet"
    );
    assert_eq!(app.instruments.label("600519"), "贵州茅台 (600519)");
    assert_eq!(industry(&app), distillery, "kept with the names");
    assert!(!app.instruments.prices_current(day));
    assert_eq!(status(&app), Some("8 个商品 (更新中)".to_string()));

    // The server's master is read whole, whatever version was kept, and takes its place; the
    // file follows.
    instruments_read(&mut app, &gw, 8);
    assert_eq!(
        gw.instrument_requests()[4..6],
        [
            "instruments day=0 rev=0 cursor= limit=1",
            "instruments day=0 rev=0 cursor= limit=0"
        ]
    );
    assert_eq!(
        (app.instruments.saved_us(), app.instruments.held()),
        (None, Some((day, 2)))
    );
    assert_eq!(app.instruments.label("600519"), "XD贵州茅 (600519)");
    assert_eq!(
        industry(&app),
        distillery,
        "the server named none, so the one kept stays"
    );
    assert!(app.instruments.prices_current(day));
    assert_eq!(status(&app), Some("8 个商品 (最新)".to_string()));
    let kept = kept_master(&file, |m| m.rev == 2);
    assert_eq!(
        kept.into_set()
            .get("600519")
            .map(|i| (i.name.clone(), i.industry.clone())),
        Some(("XD贵州茅".to_string(), distillery))
    );
    app.logout();
    drop(app);

    // A server without the master: the names kept show until its `4004`, which forgets them;
    // the file stays for a server that has it.
    let text = std::fs::read_to_string(&file).unwrap();
    gw.set(|s| s.instruments = InstrumentsAnswer::NotServed);
    let mut app = start();
    log_in(&mut app, &gw, &ca_file);
    assert_eq!(app.instruments.label("600519"), "XD贵州茅 (600519)");
    instruments_read(&mut app, &gw, 9);
    assert!(app.instruments.not_served() && app.instruments.set().is_none());
    assert_eq!(app.instruments.label("600519"), "600519");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    app.logout();
    drop(app);

    // Without the file to keep them in, a run starts with no master and saves nothing.
    gw.set(|s| s.instruments = InstrumentsAnswer::Master(FakeMaster::ready(day, 3, instrument_items())));
    let mut app = TradingApp::new(
        &ctx,
        uncached(AppConfig::for_test(|_| None, dir.path())),
        Default::default(),
        None,
    );
    log_in(&mut app, &gw, &ca_file);
    assert!(app.instruments.set().is_none());
    instruments_read(&mut app, &gw, 13);
    assert_eq!(app.instruments.held(), Some((day, 3)));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
}

#[test]
fn the_order_form_searches_the_master_and_warns_only() {
    let day = shanghai_today();
    let mut r = rig(|s| s.instruments = InstrumentsAnswer::Master(FakeMaster::ready(day, 1, instrument_items())));
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);
    instruments_read(app, gw, 4);

    // A name typed lists what matches; Enter puts the highlighted code into the field.
    type_into(ctx, app, "EURUSD / 600519", "茅台");
    let texts_now = shown(ctx, app);
    assert!(texts_now.iter().any(|t| t == "600519贵州茅台上证主板"), "{texts_now:?}");
    assert!(
        !texts_now.iter().any(|t| t == texts(Lang::ZhCn).err_symbol),
        "a name searched is no charset error"
    );
    let key = |key, pressed| egui::Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    run_frame(
        ctx,
        app,
        vec![key(egui::Key::Enter, true), key(egui::Key::Enter, false)],
    );
    assert_eq!(app.order_form.symbol, "600519");
    assert!(!app.order_form.suggesting);

    // Down moves the highlight; a click picks as well.
    app.order_form.set_symbol(String::new());
    type_into(ctx, app, "EURUSD / 600519", "银行");
    run_frame(
        ctx,
        app,
        vec![key(egui::Key::ArrowDown, true), key(egui::Key::ArrowDown, false)],
    );
    run_frame(
        ctx,
        app,
        vec![key(egui::Key::Enter, true), key(egui::Key::Enter, false)],
    );
    assert_eq!(app.order_form.symbol, "600000");
    app.order_form.set_symbol(String::new());
    type_into(ctx, app, "EURUSD / 600519", "3007");
    click(ctx, app, "300750宁德时代上证主板");
    assert_eq!(app.order_form.symbol, "300750");

    // The form names neither the instrument nor its close and limits, nor the price tick; a price
    // outside the limits warns, without blocking the order.
    app.order_form.qty = "5".into();
    app.order_form.set_symbol("600519".into());
    shown(ctx, app);
    assert_eq!(app.order_form.qty, "", "another symbol starts without a quantity");
    app.order_form.price = "1900".into();
    app.order_form.qty = "1".into();
    let texts_now = shown(ctx, app);
    assert!(
        texts_now.iter().any(|t| t == "超出涨跌停，交易所将拒单"),
        "{texts_now:?}"
    );
    for gone in [
        "600519贵州茅台",
        "上证主板",
        "昨收",
        "涨停",
        "A股价格最小变动单位为 0.01",
    ] {
        assert!(!texts_now.iter().any(|t| t.contains(gone)), "{gone}: {texts_now:?}");
    }
    assert!(app.order_form.build().is_ok(), "nothing blocks the order");
    app.order_form.price = "1710".into();
    let texts_now = shown(ctx, app);
    assert!(
        !texts_now.iter().any(|t| t == "超出涨跌停，交易所将拒单"),
        "inside the limits: no warning"
    );
    // A valid price shows nothing under it: no wire form, no tick error.
    for gone in ["发送值", "(171000, 2)", "不符合最小变动单位"] {
        assert!(!texts_now.iter().any(|t| t.contains(gone)), "{gone}: {texts_now:?}");
    }
    // A price off the 0.01 tick is an error, which warns without blocking (the server rejects it).
    app.order_form.price = "1710.005".into();
    let texts_now = shown(ctx, app);
    assert!(
        texts_now.iter().any(|t| t == "不符合最小变动单位 0.01，将被拒单"),
        "{texts_now:?}"
    );
    assert!(
        app.order_form.build().is_ok(),
        "the tick error does not block the order"
    );
    app.order_form.price = "1710".into();
    // A code the master does not list says so.
    app.order_form.set_symbol("601111".into());
    assert!(shown(ctx, app).iter().any(|t| t == "商品档中没有此代码"));
}

#[test]
fn clearing_or_typing_over_the_symbol_keeps_the_chart_until_another_symbol_settles() {
    let gw = start_gateway();
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    let ctx = egui::Context::default();
    let mut app = TradingApp::new(
        &ctx,
        uncached(AppConfig::for_test(|_| None, dir.path())),
        Default::default(),
        None,
    );
    app.lang = Lang::ZhCn;
    log_in(&mut app, &gw, &ca_file);
    follow_symbol(&mut app, "600519");
    wait_until(&mut app, "the chart of 600519", |a| chart_complete(a, "600519"));

    // Cleared, typed in part, a name, an FX pair: the subscription, its latest value and the chart stay.
    for typed in ["", "6005", "贵州", "EURUSD"] {
        app.order_form.symbol = typed.into();
        let t = now_us();
        assert_eq!(app.sync_market(t), None, "{typed}");
        assert_eq!(app.sync_market(t + DEBOUNCE_US), None, "{typed}");
        assert_eq!(
            (app.market.symbol(), app.chart.symbol.as_deref()),
            (Some("600519"), Some("600519")),
            "{typed}"
        );
        assert!(
            matches!(app.market.view(None, now_us()), PriceLine::Value(_)),
            "{typed}"
        );
    }
    assert!(chart_complete(&app, "600519"), "the chart keeps its bars");
    assert_eq!(gw.market_requests(), ["sub 600519"], "nothing is unsubscribed");
    // The chart's title names the symbol while the field shows another text; the form has no
    // price line.
    app.order_form.symbol = String::new();
    app.tab = Tab::Log;
    let shown = settled_frame(&ctx, &mut app);
    assert!(
        shown.iter().any(|(t, _)| t.starts_with("600519 2026/")),
        "the chart's title: {shown:?}"
    );
    assert!(
        !shown.iter().any(|(t, _)| t == "600519" || t.starts_with("最新")),
        "{shown:?}"
    );

    // Another symbol switches once it settled.
    follow_symbol(&mut app, "000002");
    wait_until(&mut app, "the chart of 000002", |a| chart_complete(a, "000002"));
    assert_eq!(gw.market_requests(), ["sub 600519", "unsub 600519", "sub 000002"]);
    // Logging out forgets the symbol.
    app.logout();
    assert_eq!((app.market.symbol(), app.chart.symbol.as_deref()), (None, None));
}

/// Runs the window's work without drawing until `done`: the events, and the replace done as a
/// cancel and a new order.
fn amend_until(app: &mut TradingApp, what: &str, done: impl Fn(&TradingApp) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        app.drain_events();
        app.sync_amend(now_us());
        if done(app) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn an_a_share_replace_cancels_the_order_and_sends_it_again_with_the_change() {
    let mut r = rig(example_account);
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);
    let zh = texts(Lang::ZhCn);
    // The day's A-share sell of 2 lots at 1688.00, a new price for it from the replace panel.
    wait_until(app, "the order snapshot", |a| {
        a.orders.find_by_client_order_id(SNAPSHOT_CL).is_some()
    });
    app.select_order(SNAPSHOT_CL);
    app.replace_form.value = "1690".into();
    let drawn = shown(ctx, app);
    // No warning that A-shares cannot be replaced: the panel just does it.
    assert!(!drawn.iter().any(|t| t.contains("不支持改单")), "{drawn:?}");
    click(ctx, app, zh.amend_send_replace);
    let a = app.amend.as_ref().expect("the replace runs");
    assert_eq!(
        (a.order_id, a.terms.side, a.terms.price, a.terms.total),
        (SNAPSHOT_ORDER_ID, Side::Sell, px(169_000), 200)
    );
    // The fake cancels it; then the order goes out again at the new price, and its ClOrdID takes the
    // old one's place in both panels.
    amend_until(app, "the replace done", |a| {
        a.amend.as_ref().is_some_and(|x| !x.is_active())
    });
    let a = app.amend.as_ref().unwrap();
    assert_eq!(
        a.stage,
        AmendStage::Done {
            client_order_id: ORDER_CL.into(),
            qty: 200
        }
    );
    let seen = gw.seen();
    let (cancel, new) = (
        seen.iter().position(|s| *s == format!("cancel {SNAPSHOT_ORDER_ID}")),
        seen.iter().position(|s| s == "new 600519 Sell 1690.00 200"),
    );
    assert!(
        matches!((cancel, new), (Some(c), Some(n)) if c < n),
        "the cancel, then the new order: {seen:?}"
    );
    assert_eq!(
        (app.replace_form.target.as_str(), app.cancel_form.target.as_str()),
        (ORDER_CL, ORDER_CL)
    );
    assert_eq!(
        app.orders.find(SNAPSHOT_ORDER_ID).map(|o| o.status),
        Some(OrdStatus::Canceled)
    );
    let drawn = shown(ctx, app);
    let done = zh.amend_done.replace("{id}", ORDER_CL);
    assert!(drawn.contains(&done), "{drawn:?}");
    // The line stays while the panel names the old or the new order, and goes once it names another.
    app.replace_form.target = SNAPSHOT_CL.into();
    assert!(shown(ctx, app).contains(&done));
    app.replace_form.target = "Nrcrr9idbTzz".into();
    assert!(!shown(ctx, app).contains(&done));
}

#[test]
fn an_a_share_replace_stops_without_a_new_order_when_the_cancel_is_refused() {
    let mut r = rig(example_account);
    let (app, gw) = (&mut r.app, &r.gw);
    wait_until(app, "the order snapshot", |a| {
        a.orders.find_by_client_order_id(SNAPSHOT_CL).is_some()
    });
    app.start_amend(SNAPSHOT_ORDER_ID, ReplaceChange::Qty(500));
    let cancel_ref = app
        .amend
        .as_ref()
        .and_then(|a| a.cancel_ref())
        .expect("the cancel was sent");
    // A refusal of the cancel, as the account service sends it, ends the replace before the fake's
    // report arrives.
    app.handle_event(kunlun_client::Event::Reject(Reject {
        code: 5009,
        ref_msg_type: MsgType::Cancel.as_u8(),
        client_ref: cancel_ref,
        text: "too late to cancel".into(),
    }));
    assert_eq!(
        app.amend.as_ref().map(|a| a.stage.clone()),
        Some(AmendStage::Stopped(AmendStop::CancelRejected))
    );
    amend_until(app, "the fake's cancel report", |a| {
        a.orders
            .find(SNAPSHOT_ORDER_ID)
            .is_some_and(|o| o.status == OrdStatus::Canceled)
    });
    std::thread::sleep(Duration::from_millis(100));
    app.drain_events();
    app.sync_amend(now_us());
    assert!(
        !gw.seen().iter().any(|s| s.starts_with("new ")),
        "no new order: {:?}",
        gw.seen()
    );
}

#[test]
fn a_double_right_click_fills_the_replace_form_and_the_side_keys_pick_the_side() {
    let mut r = rig(example_account);
    let (app, ctx) = (&mut r.app, &r.ctx);
    app.order_form.price = "1700.00".into();
    app.replace_form.target = SNAPSHOT_CL.into();
    (app.replace_form.change, app.replace_form.value) = (ReplaceKind::Qty, "3".into());
    // One right click: the new order form, and 交易 opens.
    app.set_side_tab(SideTab::Tasks);
    app.chart_right_click(10.0, (100.0, 50.0), px(171_000));
    assert_eq!(
        (app.order_form.price.as_str(), app.side_tab),
        ("1710.00", SideTab::Trade)
    );
    // A second one at once: the replace form gets a new price, its target stays, and the new order
    // form keeps what it had before the first.
    app.set_side_tab(SideTab::Tasks);
    app.chart_right_click(10.2, (101.0, 52.0), px(171_200));
    assert_eq!(
        (app.order_form.price.as_str(), app.side_tab),
        ("1700.00", SideTab::Trade)
    );
    assert_eq!(
        (
            app.replace_form.change,
            app.replace_form.value.as_str(),
            app.replace_form.target.as_str()
        ),
        (ReplaceKind::Price, "1712.00", SNAPSHOT_CL)
    );
    // Without a target the replace form takes the price all the same.
    app.replace_form.target.clear();
    app.chart_right_click(20.0, (0.0, 0.0), px(169_900));
    app.chart_right_click(20.1, (0.0, 0.0), px(169_900));
    assert_eq!(
        (app.replace_form.value.as_str(), app.replace_form.target.as_str()),
        ("1699.00", "")
    );

    // The side keys pick the side and open 交易; with Ctrl held they do nothing.
    let key = |key: egui::Key, modifiers: egui::Modifiers| {
        vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }]
    };
    app.set_side_tab(SideTab::Tasks);
    run_frame(ctx, app, key(egui::Key::S, egui::Modifiers::NONE));
    assert_eq!((app.order_form.side, app.side_tab), (Side::Sell, SideTab::Trade));
    run_frame(ctx, app, key(egui::Key::L, egui::Modifiers::CTRL));
    assert_eq!(app.order_form.side, Side::Sell);
    run_frame(ctx, app, key(egui::Key::L, egui::Modifiers::NONE));
    assert_eq!(app.order_form.side, Side::Buy);
    // Typed into a field, the letters are text.
    let drawn = run_frame(ctx, app, vec![]);
    let field = drawn
        .iter()
        .find(|(t, _)| t == "1700.00")
        .map(|(_, r)| r.center())
        .expect("the price field");
    let button = |pressed| egui::Event::PointerButton {
        pos: field,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    run_frame(ctx, app, vec![egui::Event::PointerMoved(field), button(true)]);
    run_frame(ctx, app, vec![button(false)]);
    assert!(ctx.wants_keyboard_input(), "the price field has the keyboard");
    run_frame(ctx, app, key(egui::Key::S, egui::Modifiers::NONE));
    assert_eq!(app.order_form.side, Side::Buy, "a key typed into a field picks no side");
}

#[test]
fn the_quantity_shortcuts_take_a_share_of_todays_target_quantity() {
    let today = shanghai_day(now_us()).unwrap();
    let mut r = rig(|s| {
        example_account(s);
        s.targets = vec![TargetSnapshot {
            trading_day: today,
            legs_day: today,
            ..example_target()
        }];
    });
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);
    set_price(app, gw, "600519", 171_000);
    // 3,000,000.00 at 1,710.00: 18 lots, as the plan tab's target quantity.
    assert_eq!(app.qty_base("600519", now_us()), Ok(18));
    app.order_form.symbol = "600519".into();
    click(ctx, app, "50%");
    assert_eq!(app.order_form.qty, "9");
    click(ctx, app, "30%");
    assert_eq!(app.order_form.qty, "5", "5.4 lots cut down");
    click(ctx, app, "100%");
    assert_eq!(app.order_form.qty, "18");
    // Another symbol has no plan: the quantity of the last one is gone and the shortcuts are off.
    assert_eq!(
        app.qty_base("000001", now_us()),
        Err(crate::model::qty_shortcuts::BaseOff::NoPlan)
    );
    app.order_form.symbol = "000001".into();
    click(ctx, app, "10%");
    assert_eq!(app.order_form.qty, "");
    // Tomorrow's target is no plan for today.
    gw.set(|s| {
        s.targets = vec![TargetSnapshot {
            trading_day: today + 1,
            ..example_target()
        }]
    });
    app.positions.targets = vec![TargetSnapshot {
        trading_day: today + 1,
        ..example_target()
    }];
    assert_eq!(
        app.qty_base("600519", now_us()),
        Err(crate::model::qty_shortcuts::BaseOff::NoPlan)
    );
}

/// Clicks the `n`th text `label` from the top and returns the texts drawn afterwards.
fn click_nth(ctx: &egui::Context, app: &mut TradingApp, label: &str, n: usize) -> Vec<String> {
    let drawn = settled_frame(ctx, app);
    let mut places: Vec<egui::Rect> = drawn.iter().filter(|(t, _)| t == label).map(|(_, r)| *r).collect();
    places.sort_by(|a, b| a.top().total_cmp(&b.top()));
    let pos = places
        .get(n)
        .unwrap_or_else(|| panic!("no {label:?} number {n}: {drawn:?}"))
        .center();
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    run_frame(ctx, app, vec![egui::Event::PointerMoved(pos)]);
    run_frame(ctx, app, vec![button(true)]);
    run_frame(ctx, app, vec![button(false)]);
    shown(ctx, app)
}

#[test]
fn the_arrows_beside_the_price_move_it_by_the_step_typed_which_is_kept() {
    let mut r = rig(example_account);
    let file = crate::model::price_step::file_in(r._dir.path());
    let mut app = std::mem::replace(
        &mut r.app,
        TradingApp::new(
            &r.ctx,
            uncached(AppConfig::for_test(|_| None, r._dir.path())),
            Default::default(),
            None,
        ),
    )
    .with_price_step_file(Some(file.clone()));
    let (app, gw, ctx) = (&mut app, &r.gw, &r.ctx);
    set_price(app, gw, "600519", 171_000);
    // Without a symbol the arrows do nothing.
    click_nth(ctx, app, "▲", 0);
    assert_eq!(app.order_form.price, "");
    // The first click takes the latest price, the next ones move it.
    app.order_form.symbol = "600519".into();
    click_nth(ctx, app, "▲", 0);
    assert_eq!(app.order_form.price, "1710.00");
    click_nth(ctx, app, "▲", 0);
    assert_eq!(app.order_form.price, "1710.01");
    click_nth(ctx, app, "▼", 0);
    click_nth(ctx, app, "▼", 0);
    assert_eq!(app.order_form.price, "1709.99");
    // Another step, typed between the arrows; it is kept once the field is left.
    let select_all = egui::Event::Key {
        key: egui::Key::A,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    };
    let type_step = |app: &mut TradingApp, now: &str, text: &str| {
        click_nth(ctx, app, now, 0);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(3200.0, 1200.0))),
            modifiers: egui::Modifiers::COMMAND,
            events: vec![select_all.clone()],
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.frame(ctx));
        run_frame(ctx, app, vec![egui::Event::Text(text.into())]);
    };
    type_step(app, "0.01", "0.5");
    assert!(!file.exists(), "not at every key");
    click_nth(ctx, app, "▲", 0);
    assert_eq!(app.order_form.price, "1710.49");
    assert!(std::fs::read_to_string(&file).unwrap().contains("\"cna\":\"0.50\""));
    // Below the tick it is one tick, above the most it is the most.
    type_step(app, "0.50", "0.001");
    let texts_now = click_nth(ctx, app, "▼", 0);
    assert_eq!(app.order_form.price, "1710.48");
    assert!(texts_now.iter().any(|t| t == "0.01"), "{texts_now:?}");
    type_step(app, "0.01", "999");
    click_nth(ctx, app, "▲", 0);
    assert_eq!(app.order_form.price, "1720.48");
    // FX has a step of its own, and a price without a latest one is needed first.
    app.order_form.symbol = "EURUSD".into();
    app.order_form.price = "1.08345".into();
    let texts_now = click_nth(ctx, app, "▲", 0);
    assert_eq!(app.order_form.price, "1.08355");
    assert!(texts_now.iter().any(|t| t == "0.00010"), "{texts_now:?}");
    app.order_form.symbol = "600519".into();
    let texts_now = shown(ctx, app);
    assert!(texts_now.iter().any(|t| t == "10.00"), "{texts_now:?}");
    // The next run starts with what was kept.
    let mut again = crate::model::price_step::load(&file).unwrap();
    assert!(!again.take_changed());
    let (market, tick) = crate::model::price_step::tick_of("600519").unwrap();
    assert_eq!(again.step(market, tick).to_string(), "10.00");
}

#[test]
fn the_replace_form_has_the_arrows_from_the_orders_price_and_the_quantity_shortcuts() {
    let today = shanghai_day(now_us()).unwrap();
    let mut r = rig(|s| {
        example_account(s);
        s.targets = vec![TargetSnapshot {
            trading_day: today,
            legs_day: today,
            ..example_target()
        }];
        s.extra_orders = vec![other_order(920, "600519", Side::Buy, 100, 171_000, OrdStatus::New)];
    });
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);
    wait_until(app, "the order", |a| a.orders.find(920).is_some());
    set_price(app, gw, "600519", 171_500);
    let cl = app.orders.find(920).unwrap().client_order_id.clone();
    app.replace_form.select(&cl);
    assert!(app.replace_form.target_client_order_id().is_ok());
    app.order_form.symbol = "600519".into();
    // The second pair of arrows is the replace form's: from the price of the order, not the latest.
    click_nth(ctx, app, "▲", 1);
    assert_eq!(app.replace_form.value, "1710.01");
    click_nth(ctx, app, "▼", 1);
    click_nth(ctx, app, "▼", 1);
    assert_eq!(app.replace_form.value, "1709.99");
    assert_eq!(app.order_form.price, "", "the new order form is as it was");
    // A new quantity has the shortcuts over today's plan, 18 lots; a new price has none.
    let shortcuts = |texts: &[String]| texts.iter().filter(|t| *t == "20%").count();
    assert_eq!(shortcuts(&shown(ctx, app)), 1, "the new order form's");
    app.replace_form.change = ReplaceKind::Qty;
    app.replace_form.value.clear();
    assert_eq!(shortcuts(&shown(ctx, app)), 2);
    click_nth(ctx, app, "20%", 1);
    assert_eq!(app.replace_form.value, "3", "3.6 lots cut down");
    click_nth(ctx, app, "100%", 1);
    assert_eq!(app.replace_form.value, "18");
}

#[test]
fn the_finder_lists_the_instruments_by_industry_and_puts_the_one_picked_into_the_form() {
    let day = shanghai_today();
    let rows = crate::model::instruments::tests::classified(instrument_items());
    let mut r = rig(|s| s.instruments = InstrumentsAnswer::Master(FakeMaster::ready(day, 1, rows)));
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);
    instruments_read(app, gw, 4);
    app.order_form.symbol = "000002".into();
    app.order_form.qty = "7".into();
    let texts_now = click(ctx, app, "查询");
    assert!(app.finder.open);
    for part in ["查询商品", "全部产业 (8)", "银行 (2)", "未分类 (4)", "共 8 个"] {
        assert!(texts_now.iter().any(|t| t == part), "{part}: {texts_now:?}");
    }
    // An industry narrows the list down; the text does so within it.
    let texts_now = click(ctx, app, "银行 (2)");
    assert!(
        texts_now.iter().any(|t| t == "股份制银行 (1)"),
        "the group opens: {texts_now:?}"
    );
    assert!(texts_now.iter().any(|t| t == "共 2 个"), "{texts_now:?}");
    assert!(texts_now.iter().any(|t| t == "浦发银行") && !texts_now.iter().any(|t| t == "贵州茅台"));
    type_into(ctx, app, "代码或名称", "浦发");
    let texts_now = shown(ctx, app);
    assert!(texts_now.iter().any(|t| t == "共 1 个"), "{texts_now:?}");
    // A click on the row takes the code, and the quantity of the last symbol is gone.
    click(ctx, app, "浦发银行");
    assert_eq!((app.order_form.symbol.as_str(), app.finder.open), ("600000", false));
    assert_eq!(app.order_form.qty, "");
    // Opened again it is as it was left; Escape closes it.
    click(ctx, app, "查询");
    assert_eq!(app.finder.query, "浦发");
    let escape = |pressed| egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    run_frame(ctx, app, vec![escape(true), escape(false)]);
    assert!(!app.finder.open);
    // From a server that sends no industries the instruments are found all the same.
    let mut r = rig(|s| s.instruments = InstrumentsAnswer::Master(FakeMaster::ready(day, 1, instrument_items())));
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);
    instruments_read(app, gw, 4);
    let texts_now = click(ctx, app, "查询");
    assert!(texts_now.iter().any(|t| t == "服务器未提供产业资料"), "{texts_now:?}");
    assert!(texts_now.iter().any(|t| t == "共 8 个"));
    // Without a master there is nothing to find: the button is off.
    let mut r = rig(|_| {});
    assert!(r.app.instruments.set().is_none());
    click(&r.ctx, &mut r.app, "查询");
    assert!(!r.app.finder.open);
}

#[test]
fn the_chart_reads_only_the_days_the_bar_cache_lacks() {
    let gw = start_gateway();
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    let ctx = egui::Context::default();
    let mut app = TradingApp::new(
        &ctx,
        uncached(AppConfig::for_test(|_| None, dir.path())),
        Default::default(),
        None,
    );
    log_in(&mut app, &gw, &ca_file);
    follow_symbol(&mut app, "600519");
    wait_until(&mut app, "the chart of 600519", |a| {
        chart_complete(a, "600519") && a.chart_load.is_none()
    });
    let bars = app.chart.bars.clone();

    // With the cache: a load reads the window whole, then keeps every closed day of it; the market
    // data day has a forming bar, so it ends the day before.
    app.bar_cache = BarCache::new(100);
    let loads = gw.bar_loads("600519");
    let req = app.chart.reload(now_us()).unwrap();
    let (first, _) = load_days(&req).unwrap();
    app.start_chart_load(req);
    wait_until(&mut app, "the first load", |a| {
        chart_complete(a, "600519") && a.chart_load.is_none()
    });
    assert_eq!(gw.bar_loads("600519"), loads + 1);
    assert_eq!(app.bar_cache.kept("600519"), Some((first, 20_261_030)));

    // The next load reads the market data day alone, and the chart shows what it showed.
    let req = app.chart.reload(now_us()).unwrap();
    app.start_chart_load(req);
    wait_until(&mut app, "the second load", |a| {
        chart_complete(a, "600519") && a.chart_load.is_none()
    });
    assert_eq!(gw.bar_loads("600519"), loads + 2);
    assert_eq!(gw.bar_ranges("600519").last(), Some(&(MD_OPEN, MD_OPEN + 330 * MINUTE)));
    assert_eq!(app.chart.bars, bars);
    assert_eq!(app.bar_cache.kept("600519"), Some((first, 20_261_030)));

    // The logout keeps it for the next login to the same server; a login to another server
    // forgets it.
    app.logout();
    assert_eq!(app.bar_cache.kept("600519"), Some((first, 20_261_030)));
    let same = app.cfg.connection.addr.clone();
    app.keep_market_data_for(&same);
    assert_eq!(app.bar_cache.kept("600519"), Some((first, 20_261_030)));
    app.keep_market_data_for("10.0.0.1:8888");
    assert_eq!(app.bar_cache.len(), 0);
}

#[test]
fn the_trade_and_tasks_tabs_open_equally_wide() {
    let mut r = rig(|s| {
        example_account(s);
        s.tasks = TaskAnswer::Tasks(task_list(vec![building(12)]));
    });
    let (app, ctx) = (&mut r.app, &r.ctx);
    let width = |ctx: &egui::Context| {
        egui::containers::panel::PanelState::load(ctx, egui::Id::new("forms")).map(|s| s.rect.width())
    };
    app.order_form.symbol = "600519".into();
    for _ in 0..5 {
        run_frame(ctx, app, vec![]);
    }
    assert_eq!(width(ctx), Some(super::SIDE_PANEL_WIDTH), "交易 at start");
    app.side_tab = SideTab::Tasks;
    for _ in 0..5 {
        run_frame(ctx, app, vec![]);
    }
    assert_eq!(width(ctx), Some(super::SIDE_PANEL_WIDTH), "任务 takes no more room");
}

/// The texts a frame drew with where, and the rectangles it filled with a visible colour.
fn drawn_parts(out: egui::FullOutput) -> (Vec<(String, egui::Rect)>, Vec<egui::Rect>) {
    let (mut texts, mut filled) = (Vec::new(), Vec::new());
    let mut shapes: Vec<egui::Shape> = out.shapes.into_iter().map(|c| c.shape).collect();
    while let Some(shape) = shapes.pop() {
        match shape {
            egui::Shape::Vec(v) => shapes.extend(v),
            egui::Shape::Text(t) => texts.push((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2()))),
            egui::Shape::Rect(r) if r.fill.a() > 0 => filled.push(r.rect),
            _ => {}
        }
    }
    (texts, filled)
}

/// The texts a frame drew.
fn texts_drawn(out: egui::FullOutput) -> Vec<String> {
    drawn_parts(out).0.into_iter().map(|(text, _)| text).collect()
}

#[test]
fn a_screenshot_waits_for_the_menu_to_close_then_is_copied_or_saved() {
    let ctx = egui::Context::default();
    let dir = tempfile::tempdir().unwrap();
    let saved_in = dir.path().join("screenshots");
    let cfg = AppConfig::for_test(|_| None, dir.path());
    let mut app = TradingApp::new(&ctx, uncached(cfg.clone()), Default::default(), None)
        .with_screenshot_dir(Some(saved_in.clone()));
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
    let clock = std::cell::Cell::new(0.0);
    let input = |events: Vec<egui::Event>| {
        clock.set(clock.get() + 0.1);
        egui::RawInput {
            screen_rect: Some(screen),
            events,
            time: Some(clock.get()),
            ..Default::default()
        }
    };

    // The status bar carries the button next to the settings, logged out too.
    app.lang = Lang::ZhCn;
    let drawn = texts_drawn(ctx.run(input(vec![]), |ctx| app.frame(ctx)));
    assert!(
        drawn.iter().any(|t| t == "截图") && drawn.iter().any(|t| t == "设置"),
        "{drawn:?}"
    );
    assert!(!app.screenshots.busy());

    // Copy: the window is asked for its pixels once the menu closed, two frames after the pick;
    // another pick meanwhile is ignored. The image on the clipboard is the window's, opaque.
    shots::pick(&mut app, ShotTarget::Window, ShotAction::Copy, &ctx);
    assert!(app.screenshots.busy());
    shots::pick(&mut app, ShotTarget::Window, ShotAction::Save, &ctx);
    let (frames, asked) = until_screenshot(&ctx, &mut app, &|| input(vec![]));
    assert_eq!(
        frames,
        usize::from(WAIT_FRAMES) + 1,
        "picked between frames: the third frame is taken"
    );
    let out = ctx.run(input(vec![window_pixels(asked, [1600, 1200])]), |ctx| app.frame(ctx));
    let copied = copied_image(&out).expect("the window was copied");
    assert_eq!(copied.size, [1600, 1200], "in pixels, not points");
    assert_eq!(
        (copied.pixels[0], copied.pixels[1_600 * 2 + 5]),
        (shot_pixel(0, 0, 255), shot_pixel(5, 2, 255))
    );
    assert_eq!(app.screenshots.outcome(), Some(&ShotOutcome::Copied));
    assert!(!app.screenshots.busy());
    let drawn = texts_drawn(ctx.run(input(vec![]), |ctx| app.frame(ctx)));
    assert!(drawn.iter().any(|t| t == "已复制到剪贴板"), "{drawn:?}");

    // Save: written on a thread of its own into screenshots/ as <symbol>_<time>.png, `kunlun`
    // while the chart shows no symbol.
    shots::pick(&mut app, ShotTarget::Window, ShotAction::Save, &ctx);
    let (_, asked) = until_screenshot(&ctx, &mut app, &|| input(vec![]));
    let out = ctx.run(input(vec![window_pixels(asked, [64, 48])]), |ctx| app.frame(ctx));
    assert!(copied_image(&out).is_none(), "saving copies nothing");
    let deadline = Instant::now() + Duration::from_secs(20);
    while app.screenshots.busy() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the screenshot to be saved"
        );
        std::thread::sleep(Duration::from_millis(10));
        let _ = ctx.run(input(vec![]), |ctx| app.frame(ctx));
    }
    let Some(ShotOutcome::Saved(path)) = app.screenshots.outcome().cloned() else {
        panic!("not saved: {:?}", app.screenshots.outcome());
    };
    assert_eq!(path.parent(), Some(saved_in.as_path()));
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        name.starts_with("kunlun_20") && name.ends_with(".png") && name.len() == "kunlun_20261117_143025.png".len(),
        "{name}"
    );
    let read = image::open(&path).unwrap().to_rgb8();
    assert_eq!(
        (read.width(), read.height(), read.get_pixel(5, 2).0),
        (64, 48, [5, 2, 7])
    );
    let drawn = texts_drawn(ctx.run(input(vec![]), |ctx| app.frame(ctx)));
    assert!(drawn.contains(&format!("已保存 {name}")), "{drawn:?}");

    // The chart's screenshot needs the chart: logged out it fails without asking the window.
    shots::pick(&mut app, ShotTarget::Chart, ShotAction::Copy, &ctx);
    for _ in 0..=WAIT_FRAMES {
        assert!(screenshot_asked(&ctx.run(input(vec![]), |ctx| app.frame(ctx))).is_none());
    }
    assert_eq!(
        app.screenshots.outcome(),
        Some(&ShotOutcome::Failed(ShotFailure::NoChart))
    );
    let drawn = texts_drawn(ctx.run(input(vec![]), |ctx| app.frame(ctx)));
    assert!(drawn.iter().any(|t| t == "截图失败：价格走势未显示"), "{drawn:?}");

    // The pixels of another screenshot are not taken; without its own the screenshot fails after
    // the timeout, and the next one can be picked.
    shots::pick(&mut app, ShotTarget::Window, ShotAction::Copy, &ctx);
    until_screenshot(&ctx, &mut app, &|| input(vec![]));
    let out = ctx.run(input(vec![window_pixels(egui::UserData::new(7u8), [8, 8])]), |ctx| {
        app.frame(ctx)
    });
    assert!(copied_image(&out).is_none() && app.screenshots.busy());
    clock.set(clock.get() + REPLY_TIMEOUT_S);
    let _ = ctx.run(input(vec![]), |ctx| app.frame(ctx));
    assert_eq!(
        app.screenshots.outcome(),
        Some(&ShotOutcome::Failed(ShotFailure::NoReply))
    );
    assert!(!app.screenshots.busy());

    // Without the executable's directory nothing is saved, and the window is not asked.
    let mut bare = TradingApp::new(&ctx, uncached(cfg), Default::default(), None);
    shots::pick(&mut bare, ShotTarget::Window, ShotAction::Save, &ctx);
    assert_eq!(
        bare.screenshots.outcome(),
        Some(&ShotOutcome::Failed(ShotFailure::NoDir))
    );
    assert!(!bare.screenshots.busy());
}

#[test]
fn the_screenshot_menu_has_framed_centred_buttons_and_opens_the_save_folder() {
    let ctx = egui::Context::default();
    let dir = tempfile::tempdir().unwrap();
    let saved_in = dir.path().join("screenshots");
    let cfg = AppConfig::for_test(|_| None, dir.path());
    let mut app = TradingApp::new(&ctx, uncached(cfg.clone()), Default::default(), None)
        .with_screenshot_dir(Some(saved_in.clone()));
    app.lang = Lang::ZhCn;
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
    let input = |events: Vec<egui::Event>| egui::RawInput {
        screen_rect: Some(screen),
        events,
        ..Default::default()
    };

    // A click on 截图 opens the menu: two rows of copy and save, the folder's button below.
    let (texts, _) = drawn_parts(ctx.run(input(vec![]), |ctx| app.frame(ctx)));
    let at = texts
        .iter()
        .find(|(t, _)| t == "截图")
        .expect("the status bar's button")
        .1
        .center();
    let press = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let mut out = None;
    for events in [
        vec![egui::Event::PointerMoved(at)],
        vec![press(true)],
        vec![press(false)],
        vec![],
    ] {
        out = Some(ctx.run(input(events), |ctx| app.frame(ctx)));
    }
    let (texts, filled) = drawn_parts(out.unwrap());
    let menu: Vec<&(String, egui::Rect)> = texts.iter().filter(|(_, r)| r.top() > at.y).collect();
    let names: Vec<&str> = menu.iter().map(|(t, _)| t.as_str()).collect();
    for name in ["整个程序", "价格走势", "打开保存目录"] {
        assert_eq!(names.iter().filter(|n| **n == name).count(), 1, "{name} in {names:?}");
    }
    // Each button is filled while nothing hovers it (a menu's buttons are not), as small as the
    // App's other buttons: just around its text, which sits in its middle, the folder's too (the
    // menu does not stretch it to its width).
    let button_of = |text: &egui::Rect| {
        filled
            .iter()
            .filter(|r| r.contains(text.center()))
            .min_by(|a, b| a.area().total_cmp(&b.area()))
            .copied()
            .unwrap()
    };
    let style = ctx.style();
    let mut buttons = 0;
    for (text, rect) in menu
        .iter()
        .filter(|(t, _)| t == "复制" || t == "保存" || t == "打开保存目录")
    {
        let button = button_of(rect);
        buttons += 1;
        assert!(
            button.width() <= rect.width() + 2.0 * style.spacing.button_padding.x + 1.0,
            "{text} hugged by {button:?}: {rect:?}"
        );
        assert!(
            button.height()
                <= style
                    .spacing
                    .interact_size
                    .y
                    .max(rect.height() + 2.0 * style.spacing.button_padding.y)
                    + 1.0,
            "{text}: {button:?}"
        );
        assert!(
            button.center().distance(rect.center()) < 1.0,
            "{text} centred in {button:?}: {rect:?}"
        );
    }
    assert_eq!(buttons, 5, "copy and save in both rows, the folder's below: {names:?}");

    // Opening the folder creates it first and hands it to the file manager.
    assert!(!saved_in.exists());
    let mut opened = None;
    shots::open_dir(&mut app, &ctx, |dir| {
        opened = Some(dir.to_path_buf());
        Ok(())
    });
    assert_eq!(opened.as_deref(), Some(saved_in.as_path()));
    assert!(saved_in.is_dir());
    assert_eq!(app.screenshots.outcome(), None, "nothing to note");

    // A file manager that cannot be started is noted.
    shots::open_dir(&mut app, &ctx, |_| {
        Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no file manager"))
    });
    assert_eq!(
        app.screenshots.outcome(),
        Some(&ShotOutcome::OpenFailed("no file manager".into()))
    );
    let drawn = texts_drawn(ctx.run(input(vec![]), |ctx| app.frame(ctx)));
    assert!(
        drawn.iter().any(|t| t == "无法打开保存目录：no file manager"),
        "{drawn:?}"
    );

    // Without the executable's directory there is no folder to open.
    let mut bare = TradingApp::new(&ctx, uncached(cfg), Default::default(), None);
    shots::open_dir(&mut bare, &ctx, |_| panic!("no folder to open"));
    assert_eq!(bare.screenshots.outcome(), None);
}

// ------------------------------------------------------------------------ system announcements

/// The announcements listed, oldest first: number, revision and whether it is an early end.
fn announcement_rows(app: &TradingApp) -> Vec<(u64, u32, bool)> {
    let mut out: Vec<(u64, u32, bool)> = app
        .notices
        .newest_first()
        .filter_map(|n| match &n.kind {
            NoticeKind::Announcement(a) => Some((a.id, a.rev, a.is_ended())),
            _ => None,
        })
        .collect();
    out.reverse();
    out
}

/// Pushes `a` to every connection of `gw` as kunlun-dispatch sends it.
fn announce(gw: &FakeGateway, a: &kunlun_client::Announcement) {
    gw.push(Downstream::Notification(
        crate::model::announcements::tests::notification(a),
    ));
}

#[test]
fn system_announcements_are_listed_in_full_shown_as_banners_and_taken_down_when_they_end() {
    use crate::model::announcements::ms_of;
    use crate::model::announcements::tests::{custom, ended, upgrade, with, UPGRADE_ZH};
    use crate::ui::announce_banner::{until, CLOSE};
    use kunlun_client::{AnnouncementSeverity as Sev, AnnouncementTexts};

    let mut r = rig(|_| {});
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);
    let zh = texts(Lang::ZhCn);
    let has = |drawn: &[String], text: &str| drawn.iter().any(|t| t == text);
    let now_ms = ms_of(now_us());

    // A maintenance notice in effect: one row in full at its start, one more unread, a banner with
    // its expected end; logged in, the status bar has no word on it.
    let notice = upgrade(17, now_ms - 1_000);
    let unread = app.notices.unread();
    announce(gw, &notice);
    wait_until(app, "the announcement", |a| a.notices.unread() == unread + 1);
    assert_eq!(announcement_rows(app), [(17, 1, false)]);
    let row = app.notices.newest_first().next().unwrap();
    assert_eq!(row.ts_us, (now_ms - 1_000) as u64 * 1_000, "listed at its start");
    assert_eq!(
        message(zh, Lang::ZhCn, row),
        (format!("【公告】{UPGRADE_ZH}"), "A1001 maintenance_upgrade".to_string())
    );
    let end = until(zh, &app.cfg.tz, &notice, now_us()).unwrap();
    let drawn = shown(ctx, app);
    assert!(
        has(&drawn, "【公告】") && has(&drawn, UPGRADE_ZH) && has(&drawn, &end) && has(&drawn, CLOSE),
        "{drawn:?}"
    );
    assert!(!has(&drawn, zh.announce_maintenance), "{drawn:?}");

    // The same again, as after a reconnect, is no row; a later revision replaces the text.
    announce(gw, &notice);
    let longer = with(&notice, |w| {
        w.rev = 2;
        w.end_ms = Some(now_ms + 600_000);
        w.texts = AnnouncementTexts::new(
            "系统维护升级中，预计 10 分钟后恢复。",
            "Maintenance; back in about 10 minutes.",
        );
    });
    announce(gw, &longer);
    wait_until(app, "the later revision", |a| announcement_rows(a).len() == 2);
    assert_eq!(announcement_rows(app), [(17, 1, false), (17, 2, false)]);
    assert_eq!(app.notices.unread(), unread + 2);
    let drawn = shown(ctx, app);
    assert!(
        has(&drawn, "系统维护升级中，预计 10 分钟后恢复。") && !has(&drawn, UPGRADE_ZH),
        "{drawn:?}"
    );

    // An instant critical one shows its banner first, without an end; an instant info one, a lasting
    // info one and one already over (the computer's clock ahead) are listed only.
    let flash = custom(
        30,
        Sev::Critical,
        now_ms,
        0,
        Some("五分钟后收盘，请及时处理委托。"),
        None,
    );
    let quick = custom(29, Sev::Info, now_ms, 0, Some("今日行情数据已更新。"), None);
    let info = custom(
        31,
        Sev::Info,
        now_ms,
        30,
        Some("A股于 11月19日 休市。"),
        Some("China A-shares is closed on Nov 19."),
    );
    let over = with(&upgrade(32, now_ms - 400_000), |w| {
        w.texts = AnnouncementTexts::new("系统维护已过时。", "Over.")
    });
    for a in [&flash, &quick, &info, &over] {
        announce(gw, a);
    }
    wait_until(app, "four more", |a| announcement_rows(a).len() == 6);
    let drawn = shown(ctx, app);
    for text in ["今日行情数据已更新。", "A股于 11月19日 休市。", "系统维护已过时。"] {
        assert!(!has(&drawn, text), "{text} has no banner: {drawn:?}");
    }
    assert!(
        has(&drawn, "五分钟后收盘，请及时处理委托。") && has(&drawn, "系统维护升级中，预计 10 分钟后恢复。"),
        "{drawn:?}"
    );
    assert_eq!(
        drawn.iter().filter(|t| t.starts_with("预计 ")).count(),
        1,
        "the instant one has no end: {drawn:?}"
    );
    // Closed with ×, it is gone; sent again, it is neither listed nor shown again.
    let drawn = click(ctx, app, CLOSE);
    assert!(
        !has(&drawn, "五分钟后收盘，请及时处理委托。") && has(&drawn, "系统维护升级中，预计 10 分钟后恢复。"),
        "{drawn:?}"
    );
    assert!(app.announcements.is_dismissed(&flash));
    announce(gw, &flash);

    // More than two banners: critical first, then the newest; the others are counted, and the
    // count opens the notifications tab, where every announcement is listed in full.
    let delayed = custom(
        33,
        Sev::Critical,
        now_ms,
        30,
        None,
        Some("Quotes from Shanghai are delayed."),
    );
    let degraded = custom(
        34,
        Sev::Warning,
        now_ms + 1_000,
        30,
        Some("分发服务暂时不稳定，正在处理。"),
        None,
    );
    announce(gw, &delayed);
    announce(gw, &degraded);
    wait_until(app, "two more", |a| announcement_rows(a).len() == 8);
    assert_eq!(
        announcement_rows(app).iter().filter(|(id, _, _)| *id == 30).count(),
        1,
        "the instant one sent again is no row"
    );
    let drawn = shown(ctx, app);
    assert!(
        !has(&drawn, "五分钟后收盘，请及时处理委托。"),
        "closed stays closed: {drawn:?}"
    );
    assert!(
        has(&drawn, "Quotes from Shanghai are delayed.") && has(&drawn, "分发服务暂时不稳定，正在处理。"),
        "{drawn:?}"
    );
    assert!(
        !has(&drawn, "系统维护升级中，预计 10 分钟后恢复。") && has(&drawn, "另有 1 则"),
        "{drawn:?}"
    );
    let drawn = click(ctx, app, "另有 1 则");
    assert_eq!((app.tab, app.notices.unread()), (Tab::Notices, 0));
    for text in [
        "【公告】五分钟后收盘，请及时处理委托。",
        "【公告】A股于 11月19日 休市。",
        "【公告】Quotes from Shanghai are delayed.",
    ] {
        assert!(has(&drawn, text), "{text} in {drawn:?}");
    }

    // Closing a banner (the first, the critical one) shows the next; the row stays listed.
    let drawn = click(ctx, app, CLOSE);
    assert!(
        !has(&drawn, "Quotes from Shanghai are delayed.") && has(&drawn, "【公告】Quotes from Shanghai are delayed."),
        "{drawn:?}"
    );
    assert!(
        has(&drawn, "分发服务暂时不稳定，正在处理。")
            && has(&drawn, "系统维护升级中，预计 10 分钟后恢复。")
            && !has(&drawn, "另有 1 则"),
        "{drawn:?}"
    );
    assert!(app.announcements.is_dismissed(&delayed));

    // The interface language switches every text; one without the language shows the other.
    app.lang = Lang::En;
    let drawn = shown(ctx, app);
    assert!(
        has(&drawn, "Maintenance; back in about 10 minutes.") && has(&drawn, "分发服务暂时不稳定，正在处理。"),
        "{drawn:?}"
    );
    assert!(
        has(&drawn, "[Announcement] China A-shares is closed on Nov 19.")
            && has(&drawn, "[Announcement] 五分钟后收盘，请及时处理委托。"),
        "{drawn:?}"
    );
    app.lang = Lang::ZhCn;

    // The end of one held takes its banner down and is listed; the end of one never held is not.
    announce(gw, &ended(&longer));
    announce(gw, &ended(&upgrade(40, now_ms)));
    announce(gw, &ended(&degraded));
    wait_until(app, "the ends", |a| announcement_rows(a).contains(&(34, 2, true)));
    assert_eq!(announcement_rows(app)[8..], [(17, 3, true), (34, 2, true)]);
    assert_eq!(
        message(zh, Lang::ZhCn, app.notices.newest_first().nth(1).unwrap()).0,
        "【公告】已结束：系统维护升级中，预计 10 分钟后恢复。"
    );
    let drawn = shown(ctx, app);
    assert!(
        !has(&drawn, "【公告】") && !has(&drawn, CLOSE),
        "no banner left: {drawn:?}"
    );
    assert!(
        has(&drawn, "【公告】已结束：分发服务暂时不稳定，正在处理。"),
        "{drawn:?}"
    );

    // A kind 8 whose text cannot be read is listed as a plain notification.
    gw.push(Downstream::Notification(kunlun_client::Notification {
        kind: 8,
        market: None,
        ts_ms: 1,
        text: "maintenance at 16:00".into(),
    }));
    wait_until(app, "the plain notification", |a| {
        a.notices
            .newest_first()
            .next()
            .is_some_and(|n| matches!(n.kind, NoticeKind::Server { kind: 8, .. }))
    });
    assert_eq!(
        message(zh, Lang::ZhCn, app.notices.newest_first().next().unwrap()).0,
        "系统公告"
    );

    // A long text wraps: in its banner within the window, in the notifications tab at its width.
    let long = "系统维护升级中，请勿在此期间下单。".repeat(17);
    announce(gw, &custom(35, Sev::Warning, now_ms, 30, Some(&long), None));
    wait_until(app, "the long one", |a| announcement_rows(a).contains(&(35, 1, false)));
    let drawn = settled_frame(ctx, app);
    let (banner, row) = (
        drawn_rect(&drawn, &long),
        drawn_rect(&drawn, &format!("【公告】{long}")),
    );
    assert!(banner.right() <= 3200.0 && banner.height() > 25.0, "{banner:?}");
    assert!(
        row.width() <= crate::ui::notices::ANNOUNCE_WRAP_WIDTH + 1.0 && row.height() > 60.0,
        "{row:?}"
    );
}

#[test]
fn a_login_lists_the_announcements_in_effect_again_and_the_maintenance_notice_outlives_a_logout() {
    use crate::bridge::Session;
    use crate::model::announcements::ms_of;
    use crate::model::announcements::tests::{custom, ended, notification, upgrade, UPGRADE_ZH};
    use kunlun_client::{AnnouncementSeverity as Sev, ConnState};

    let now_ms = ms_of(now_us());
    let notice = upgrade(17, now_ms - 1_000);
    let release = custom(
        18,
        Sev::Info,
        now_ms - 1_000,
        30,
        Some("交易程序新版本 0.0.6 已发布，下次启动时会提示更新。"),
        None,
    );
    let replay = |list: &[&kunlun_client::Announcement]| {
        list.iter()
            .map(|a| Downstream::Notification(notification(a)))
            .collect::<Vec<_>>()
    };
    // kunlun-dispatch sends the announcements in effect right after the login.
    let Rig {
        mut app,
        ctx,
        _dir: dir,
        gw,
    } = rig(|s| s.login_pushes = replay(&[&notice, &release]));
    let has = |drawn: &[String], text: &str| drawn.iter().any(|t| t == text);
    assert_eq!(announcement_rows(&app), [(17, 1, false), (18, 1, false)]);
    assert!(app.announcements.dismiss(&(17, None)), "its banner closed");

    // A reconnect brings them again: repeats, no rows; the banner stays closed.
    let marker = custom(19, Sev::Info, now_ms, 30, Some("标记"), None);
    gw.set(|s| s.login_pushes = replay(&[&notice, &release, &marker]));
    gw.drop_connections();
    wait_until(&mut app, "the login again", |a| {
        announcement_rows(a).len() == 3 && a.session().is_some_and(|s| s.state() == ConnState::LoggedIn)
    });
    assert_eq!(
        announcement_rows(&app),
        [(17, 1, false), (18, 1, false), (19, 1, false)]
    );
    assert!(app.announcements.banners(ms_of(now_us())).is_empty());

    // A logout clears the announcements with the notifications, but the login screen still shows
    // the maintenance notice and the status bar names the maintenance.
    app.logout();
    assert!(announcement_rows(&app).is_empty() && app.announcements.banners(ms_of(now_us())).is_empty());
    let drawn = shown(&ctx, &mut app);
    assert!(
        has(&drawn, &format!("最近的维护公告：{UPGRADE_ZH}")) && has(&drawn, "系统维护中"),
        "{drawn:?}"
    );

    // The next login lists the announcements in effect once more; the banner closed stays closed.
    log_in(&mut app, &gw, &dir.path().join("ca.pem"));
    assert_eq!(
        announcement_rows(&app),
        [(17, 1, false), (18, 1, false), (19, 1, false)]
    );
    assert!(app.announcements.banners(ms_of(now_us())).is_empty());

    // kunlun-system restarted while the connection was down: the login brings the notice's
    // tombstone, which ends it and is listed.
    gw.set(|s| s.login_pushes = replay(&[&ended(&notice), &release]));
    gw.drop_connections();
    wait_until(&mut app, "the end", |a| announcement_rows(a).contains(&(17, 2, true)));
    assert_eq!(app.session().map(Session::state), Some(ConnState::LoggedIn));
    assert!(app.announcements.maintenance(ms_of(now_us())).is_none());
    app.logout();
    let drawn = shown(&ctx, &mut app);
    assert!(
        !has(&drawn, &format!("最近的维护公告：{UPGRADE_ZH}")) && !has(&drawn, "系统维护中"),
        "{drawn:?}"
    );
}

#[test]
fn while_the_server_is_down_the_status_bar_and_the_login_screen_name_the_maintenance() {
    use crate::bridge::Session;
    use crate::model::announcements::ms_of;
    use crate::model::announcements::tests::{ended, notification, upgrade, UPGRADE_EN, UPGRADE_ZH};
    use kunlun_client::ConnState;

    let Rig {
        mut app,
        ctx,
        _dir: dir,
        gw,
    } = rig(|_| {});
    let zh = texts(Lang::ZhCn);
    let has = |drawn: &[String], text: &str| drawn.iter().any(|t| t == text);
    let notice = upgrade(17, ms_of(now_us()) - 1_000);
    announce(&gw, &notice);
    wait_until(&mut app, "the maintenance notice", |a| {
        announcement_rows(a) == [(17, 1, false)]
    });
    let drawn = shown(&ctx, &mut app);
    assert!(
        has(&drawn, UPGRADE_ZH) && !has(&drawn, zh.announce_maintenance),
        "logged in: the banner alone: {drawn:?}"
    );

    // The server stops: the connection drops and does not come back. Reconnecting, the status bar
    // names the maintenance beside the state; the banner stays.
    let addr = gw.addr.clone();
    drop(gw);
    wait_until(&mut app, "the disconnect", |a| {
        a.notices
            .newest_first()
            .any(|n| matches!(n.kind, NoticeKind::Disconnected(_)))
    });
    assert_ne!(app.session().map(Session::state), Some(ConnState::LoggedIn));
    let drawn = shown(&ctx, &mut app);
    assert!(
        has(&drawn, zh.announce_maintenance) && has(&drawn, UPGRADE_ZH),
        "{drawn:?}"
    );

    // Logged out: the login screen shows the notice, the status bar still names the maintenance.
    app.logout();
    let line = format!("最近的维护公告：{UPGRADE_ZH}");
    let drawn = shown(&ctx, &mut app);
    assert!(
        has(&drawn, &line) && has(&drawn, zh.announce_maintenance) && has(&drawn, zh.status_logged_out),
        "{drawn:?}"
    );
    // A login during the maintenance fails; the screen keeps the notice beside why.
    app.login.password = PASSWORD.into();
    app.start_login();
    wait_until(&mut app, "the failed login", |a| {
        matches!(a.conn, Conn::Idle) && a.login.error.is_some()
    });
    let drawn = shown(&ctx, &mut app);
    assert!(
        has(&drawn, &line) && drawn.iter().any(|t| t.starts_with(&format!("无法连接服务器 {addr}"))),
        "{drawn:?}"
    );
    app.lang = Lang::En;
    let drawn = shown(&ctx, &mut app);
    assert!(
        has(&drawn, &format!("Last maintenance notice: {UPGRADE_EN}")) && has(&drawn, "Under maintenance"),
        "{drawn:?}"
    );
    app.lang = Lang::ZhCn;

    // The server is back, kunlun-system restarted: the login brings the notice's tombstone, which
    // is not listed (the logout forgot the notice) but ends it.
    let back = start_gateway();
    back.set(|s| s.login_pushes = vec![Downstream::Notification(notification(&ended(&notice)))]);
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &back.ca_pem).unwrap();
    log_in(&mut app, &back, &ca_file);
    assert!(announcement_rows(&app).is_empty());
    assert!(app.announcements.maintenance(ms_of(now_us())).is_none());
    app.logout();
    let drawn = shown(&ctx, &mut app);
    assert!(
        !has(&drawn, &line) && !has(&drawn, zh.announce_maintenance),
        "{drawn:?}"
    );
}

/// Clicks at `pos` and returns the texts drawn afterwards.
fn click_at(ctx: &egui::Context, app: &mut TradingApp, pos: egui::Pos2) -> Vec<(String, egui::Rect)> {
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    run_frame(ctx, app, vec![egui::Event::PointerMoved(pos)]);
    run_frame(ctx, app, vec![button(true)]);
    run_frame(ctx, app, vec![button(false)]);
    settled_frame(ctx, app)
}

#[test]
fn each_tabs_settings_menu_hides_the_columns_ticked_off() {
    use crate::model::column_store;
    use crate::model::columns::Table;

    let mut r = rig(|s| {
        example_account(s);
        s.plan = PlanAnswer::Plan(example_plan());
    });
    let file = column_store::file_in(r._dir.path());
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);
    app.column_file = Some(file.clone());
    app.tabs_height = 400.0;
    wait_until(app, "the plan's symbol's subscription", |_| {
        gw.market_requests() == ["sub 600519", "sub 000002"]
    });
    set_price(app, gw, "600519", 171_000);
    let zh = texts(Lang::ZhCn);
    let has = |shown: &[(String, egui::Rect)], text: &str| shown.iter().any(|(t, _)| t == text);
    // The tab's `设置`, below the tab bar (the status bar has one of its own at the top).
    let settings = |shown: &[(String, egui::Rect)]| {
        let bar = drawn_rect(shown, zh.tab_log);
        shown
            .iter()
            .find(|(t, r)| t == zh.cols_settings && r.top() > bar.bottom())
            .map(|(_, r)| *r)
            .unwrap_or_else(|| panic!("no 设置 in the tab: {shown:?}"))
    };

    // Positions: every column at first; the menu lists the summary and the table side by side, the
    // instrument ticked and off.
    app.tab = Tab::Positions;
    let shown = settled_frame(ctx, app);
    let button = settings(&shown);
    assert!(
        button.bottom() <= drawn_rect(&shown, zh.pos_total_value).top(),
        "设置 is at the top of the tab"
    );
    assert!(has(&shown, zh.pos_col_weight) && has(&shown, zh.pos_equity) && has(&shown, zh.pos_col_liq_cost));
    let menu = click_at(ctx, app, button.center());
    let (summary, table) = (drawn_rect(&menu, zh.cols_summary), drawn_rect(&menu, zh.cols_table));
    assert!(
        (summary.top() - table.top()).abs() < 1.0 && summary.right() < table.left(),
        "{menu:?}"
    );
    assert_eq!(
        menu.iter().filter(|(t, _)| t == zh.cols_show_all).count(),
        2,
        "one per table, off while all are shown: {menu:?}"
    );
    // Each label on one line, the whole menu on the screen.
    for label in [zh.pos_col_unrealized_prior, zh.pos_col_recovery] {
        let r = menu.iter().rev().find(|(t, _)| t == label).map(|(_, r)| *r).unwrap();
        assert!(
            r.width() > r.height() * 3.0 && r.bottom() < 1_200.0 && r.left() > table.left() - 1.0,
            "{label:?} at {r:?}"
        );
    }
    // Ticking off 平仓成本 hides it at once and keeps the menu open; the menu's label is drawn
    // last, above the table.
    let liq = menu
        .iter()
        .rev()
        .find(|(t, _)| t == zh.pos_col_liq_cost)
        .map(|(_, r)| *r)
        .unwrap();
    let menu = click_at(ctx, app, liq.center());
    assert_eq!(app.hidden_columns.value(), "positions.liq_cost");
    assert_eq!(
        column_store::load(&file, ACCOUNT).hidden.value(),
        "positions.liq_cost",
        "kept for the account at the click"
    );
    assert!(has(&menu, zh.cols_table), "the menu stays open: {menu:?}");
    assert_eq!(
        menu.iter().filter(|(t, _)| t == zh.pos_col_liq_cost).count(),
        1,
        "the menu's label only: {menu:?}"
    );
    // The instrument cannot be ticked off.
    let instrument = menu
        .iter()
        .rev()
        .find(|(t, _)| t == zh.col_instrument)
        .map(|(_, r)| *r)
        .unwrap();
    click_at(ctx, app, instrument.center());
    assert_eq!(app.hidden_columns.value(), "positions.liq_cost");
    // A click outside closes the menu.
    let shown = click_at(ctx, app, egui::pos2(3_000.0, 500.0));
    assert!(
        !has(&shown, zh.cols_table) && !has(&shown, zh.pos_col_liq_cost) && has(&shown, zh.pos_col_avg_cost),
        "{shown:?}"
    );
    // The weight and the equity off: neither header nor label; the figures beside them stay.
    app.hidden_columns.set(Table::Positions, "weight", false);
    app.hidden_columns.set(Table::Summary, "equity", false);
    let shown = settled_frame(ctx, app);
    assert!(
        !has(&shown, zh.pos_col_weight) && !has(&shown, zh.pos_equity) && !has(&shown, "5,988,000.00"),
        "{shown:?}"
    );
    assert_numbers(&shown, zh.pos_col_last, &["1710.00"]);
    assert!(has(&shown, zh.pos_total_value), "{shown:?}");
    // Every figure of the summary off: no summary; the table stays.
    for c in crate::model::columns::SUMMARY_COLUMNS {
        app.hidden_columns.set(Table::Summary, c, false);
    }
    let shown = settled_frame(ctx, app);
    assert!(
        !has(&shown, zh.pos_total_value) && !has(&shown, zh.pos_exposure) && !has(&shown, "1,200,000.00"),
        "{shown:?}"
    );
    assert!(
        has(&shown, zh.pos_col_avg_cost) && has(&shown, zh.pos_col_position_pnl_day),
        "{shown:?}"
    );
    assert!(app.hidden_columns.show_all(Table::Summary));

    // Plan: the risk title goes over the first risk column shown; with none shown neither title is drawn.
    app.tab = Tab::Plan;
    app.hidden_columns.set(Table::Plan, "range", false);
    let shown = settled_frame(ctx, app);
    assert!(
        !has(&shown, zh.risk_col_range) && has(&shown, zh.risk_col_level),
        "{shown:?}"
    );
    let (risk, level) = (drawn_rect(&shown, zh.risk_group), drawn_rect(&shown, zh.risk_col_level));
    assert!(
        risk.bottom() <= level.top() && (risk.left() - level.left()).abs() < 40.0,
        "{shown:?}"
    );
    assert!(has(&shown, zh.target_group) && has(&shown, "60%"));
    app.hidden_columns.set(Table::Plan, "level", false);
    app.hidden_columns.set(Table::Plan, "traded", false);
    let shown = settled_frame(ctx, app);
    assert!(
        !has(&shown, zh.risk_group)
            && !has(&shown, zh.target_group)
            && !has(&shown, zh.risk_col_level)
            && !has(&shown, "60%"),
        "{shown:?}"
    );
    assert!(
        !has(&shown, zh.pos_col_traded) && has(&shown, zh.pos_col_traded_qty) && has(&shown, "45%"),
        "{shown:?}"
    );
    settings(&shown);

    // Funds: the used amounts off.
    app.tab = Tab::Funds;
    app.hidden_columns.set(Table::Funds, "used", false);
    let shown = settled_frame(ctx, app);
    settings(&shown);
    assert!(
        !has(&shown, zh.risk_used) && !has(&shown, "510,000.00") && has(&shown, "90,000.00") && has(&shown, "人民币"),
        "{shown:?}"
    );

    // Orders: the market off; the keyword finds only what is shown.
    app.tab = Tab::Orders;
    // `市场` names the market drop-down too.
    let count = |shown: &[(String, egui::Rect)], text: &str| shown.iter().filter(|(t, _)| t == text).count();
    let a_share = Market::CnA.describe(Lang::ZhCn);
    let shown = settled_frame(ctx, app);
    settings(&shown);
    assert!(
        has(&shown, SNAPSHOT_CL) && count(&shown, zh.col_market) == 2 && has(&shown, a_share),
        "{shown:?}"
    );
    app.order_filter.keyword = a_share.to_string();
    assert!(has(&settled_frame(ctx, app), SNAPSHOT_CL), "found in the market column");
    app.hidden_columns.set(Table::Orders, "market", false);
    let shown = settled_frame(ctx, app);
    assert!(
        count(&shown, zh.col_market) == 1 && !has(&shown, SNAPSHOT_CL) && has(&shown, zh.orders_no_match),
        "{shown:?}"
    );
    app.order_filter = OrderFilter::default();
    let shown = settled_frame(ctx, app);
    assert!(has(&shown, SNAPSHOT_CL) && !has(&shown, a_share), "{shown:?}");

    // Notices: the order off; the time and the message stay.
    app.tab = Tab::Notices;
    let kind = crate::model::notices::NoticeKind::OrderRejected { code: 5009 };
    app.notices.push(crate::model::notices::Notice {
        ts_us: now_us(),
        kind,
        client_order_id: Some(SNAPSHOT_CL.into()),
        order_id: None,
        client_ref: None,
        order: None,
        detail: String::new(),
    });
    app.hidden_columns.set(Table::Notices, "order", false);
    let shown = settled_frame(ctx, app);
    settings(&shown);
    assert!(
        !has(&shown, zh.notice_order) && has(&shown, zh.notice_time) && has(&shown, zh.notice_message),
        "{shown:?}"
    );

    // The system tab has no columns, so no 设置 of its own.
    app.tab = Tab::Log;
    let shown = settled_frame(ctx, app);
    let bar = drawn_rect(&shown, zh.tab_log);
    assert!(
        !shown
            .iter()
            .any(|(t, r)| t == zh.cols_settings && r.top() > bar.bottom()),
        "{shown:?}"
    );
    assert_eq!(
        app.hidden_columns.value(),
        "orders.market,positions.weight,positions.liq_cost,plan.range,plan.level,plan.traded,funds.used,notices.order"
    );
}

/// Draws frames until the export under way ended; returns the image a frame put on the clipboard.
fn until_exported(ctx: &egui::Context, app: &mut TradingApp) -> Option<egui::ColorImage> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(3200.0, 1200.0));
    let mut copied = None;
    loop {
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| app.frame(ctx),
        );
        copied = copied.or(copied_image(&out));
        if !app.exports.busy() {
            return copied;
        }
        assert!(Instant::now() < deadline, "timed out waiting for the export");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn each_tab_exports_its_table_as_shown_as_a_png_or_a_pdf() {
    use crate::model::columns::Table;
    use crate::model::export::ExportAction;
    use crate::ui::export::{act, ExportTab, Exports, Failure, Outcome, Pick};
    use crate::ui::{funds, orders, plan, positions};

    let mut r = rig(|s| {
        example_account(s);
        s.plan = PlanAnswer::Plan(example_plan());
    });
    let saved_in = r._dir.path().join("exports");
    let (app, gw, ctx) = (&mut r.app, &r.gw, &r.ctx);
    app.exports = Exports::new(Some(saved_in.clone()));
    app.tabs_height = 400.0;
    wait_until(app, "the plan's symbol's subscription", |_| {
        gw.market_requests() == ["sub 600519", "sub 000002"]
    });
    wait_until(app, "the order snapshot", |a| {
        a.orders.find_by_client_order_id(SNAPSHOT_CL).is_some()
    });
    set_price(app, gw, "600519", 171_000);
    let zh = texts(Lang::ZhCn);
    let strings = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let saved = |app: &TradingApp| match app.exports.outcome() {
        Some(Outcome::Saved(path)) => path.clone(),
        other => panic!("not saved: {other:?}"),
    };

    // Positions: the summary and the table as shown, without the actions and the hidden weight.
    app.tab = Tab::Positions;
    app.hidden_columns.set(Table::Positions, "weight", false);
    let sheet = positions::export_sheet(app, now_us());
    assert_eq!(sheet.title, zh.tab_positions);
    assert!(
        sheet.subtitle.starts_with(&format!("账号 {ACCOUNT} · 20")),
        "{}",
        sheet.subtitle
    );
    let [summary, table] = &sheet.sections[..] else {
        panic!("{:?}", sheet.sections)
    };
    assert_eq!(
        (summary.headers[0].as_str(), summary.rows[0][0].text.as_str()),
        (zh.pos_cash, "1,200,000.00")
    );
    assert_eq!(table.headers[..2], strings(&[zh.col_instrument, zh.pos_col_qty]));
    assert!(
        !table.headers.contains(&zh.pos_col_weight.to_string()) && !table.headers.contains(&zh.col_actions.to_string())
    );
    assert!(table.rows.iter().all(|r| r.len() == table.headers.len()));
    assert!(
        table.rows[0][0].text.contains("600519") && table.rows[0][0].mono,
        "{:?}",
        table.rows[0][0]
    );
    let last = table.headers.iter().position(|h| h == zh.pos_col_last).unwrap();
    assert_eq!(table.rows[0][last].text, "1710.00");

    // `导出` right of `设置`; its menu's `保存` of the PDF row saves the positions as a PDF.
    let shown = settled_frame(ctx, app);
    let bar = drawn_rect(&shown, zh.tab_log);
    let in_tab = |shown: &[(String, egui::Rect)], text: &str| {
        shown
            .iter()
            .find(|(t, r)| t == text && r.top() > bar.bottom())
            .map(|(_, r)| *r)
    };
    let (settings, export) = (
        in_tab(&shown, zh.cols_settings).unwrap(),
        in_tab(&shown, zh.export).expect("导出 in the tab"),
    );
    assert!(
        export.left() > settings.right() && (export.center().y - settings.center().y).abs() < 2.0,
        "{settings:?} {export:?}"
    );
    let menu = click_at(ctx, app, export.center());
    let (png, pdf) = (drawn_rect(&menu, "PNG"), drawn_rect(&menu, "PDF"));
    let on_line = |row: egui::Rect, text: &str| {
        menu.iter()
            .filter(|(t, r)| t == text && (r.center().y - row.center().y).abs() < 3.0)
            .map(|(_, r)| *r)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        (
            on_line(png, zh.copy).len(),
            on_line(png, zh.shot_save).len(),
            on_line(pdf, zh.copy).len()
        ),
        (1, 1, 0),
        "{menu:?}"
    );
    let save_pdf = on_line(pdf, zh.shot_save)[0];
    assert!(
        (save_pdf.center().x - on_line(png, zh.shot_save)[0].center().x).abs() < 2.0,
        "both 保存 in one column"
    );
    click_at(ctx, app, save_pdf.center());
    until_exported(ctx, app);
    let path = saved(app);
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        path.starts_with(&saved_in) && name.starts_with(&format!("positions_{ACCOUNT}_")) && name.ends_with(".pdf"),
        "{path:?}"
    );
    assert!(std::fs::read(&path).unwrap().starts_with(b"%PDF-1.4"));
    let note = shown_texts(&settled_frame(ctx, app));
    assert!(
        note.contains(&format!("已保存 {name}")),
        "the note beside 导出: {note:?}"
    );

    // Plan: the risk title over its first column, the risk columns tinted; saved as a PNG.
    app.tab = Tab::Plan;
    let sheet = plan::export_sheet(app, now_us());
    let plan_table = &sheet.sections[0];
    let range = plan_table.headers.iter().position(|h| h == zh.risk_col_range).unwrap();
    assert_eq!(plan_table.groups[range].text, zh.risk_group);
    assert!(plan_table.groups[..range].iter().all(|c| c.text.is_empty()));
    assert!(
        plan_table.is_tinted(range)
            && plan_table.is_tinted(range + 1)
            && !plan_table.is_tinted(0)
            && !plan_table.is_tinted(range + 2)
    );
    assert_eq!(plan_table.groups[range + 2].text, zh.target_group);
    act(app, ctx, Pick::Export(ExportAction::SavePng), ExportTab::Plan, |a| {
        plan::export_sheet(a, now_us())
    });
    assert!(app.exports.busy());
    until_exported(ctx, app);
    let path = saved(app);
    assert!(path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with(&format!("plan_{ACCOUNT}_")));
    let image = image::open(&path).unwrap();
    assert!(
        image.width() > 400 && image.height() > 100,
        "{}x{}",
        image.width(),
        image.height()
    );

    // Funds: the used amounts hidden; copied to the clipboard.
    app.hidden_columns.set(Table::Funds, "used", false);
    let sheet = funds::export_sheet(app);
    assert_eq!(
        sheet.sections[0].headers,
        strings(&[zh.risk_col_ccy, zh.risk_limit, zh.risk_remaining])
    );
    let first: Vec<&str> = sheet.sections[0].rows[0].iter().map(|c| c.text.as_str()).collect();
    assert_eq!(first, ["人民币", "600,000.00", "90,000.00"]);
    act(
        app,
        ctx,
        Pick::Export(ExportAction::CopyPng),
        ExportTab::Funds,
        funds::export_sheet,
    );
    let copied = until_exported(ctx, app).expect("the image on the clipboard");
    assert!(copied.size[0] > 200 && copied.size[1] > 100, "{:?}", copied.size);
    // In the window's colours: its background around the table.
    let [r, g, b] = crate::ui::export::palette_of(&ctx.style().visuals).background;
    assert_eq!(
        (copied.pixels[0], ctx.style().visuals.panel_fill),
        (egui::Color32::from_rgb(r, g, b), egui::Color32::from_rgb(r, g, b))
    );
    assert_eq!(app.exports.outcome(), Some(&Outcome::Copied));

    // Orders: the filters in a note; an order the filters leave out is not exported.
    app.order_filter.side = Some(Side::Sell);
    let sheet = orders::export_sheet(app);
    assert_eq!(
        sheet.notes[0].text,
        format!("筛选：{}", Side::Sell.describe(Lang::ZhCn))
    );
    let listed = &sheet.sections[0];
    assert!(!listed.headers.contains(&zh.col_actions.to_string()));
    let cl = listed.headers.iter().position(|h| h == zh.col_client_order_id).unwrap();
    assert!(listed.rows.iter().any(|r| r[cl].text == SNAPSHOT_CL));
    app.order_filter.side = Some(Side::Buy);
    app.order_filter.keyword = "nothing like it".into();
    let sheet = orders::export_sheet(app);
    assert!(sheet.sections.is_empty(), "{:?}", sheet.sections);
    let filters = format!("筛选：{} · 关键字：nothing like it", Side::Buy.describe(Lang::ZhCn));
    assert_eq!(
        sheet.notes.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(),
        [filters.as_str(), zh.orders_no_match]
    );

    // Without the executable's directory nothing is saved; copying still works.
    app.exports = Exports::new(None);
    act(
        app,
        ctx,
        Pick::Export(ExportAction::SavePdf),
        ExportTab::Orders,
        orders::export_sheet,
    );
    assert_eq!(
        (app.exports.outcome(), app.exports.busy()),
        (Some(&Outcome::Failed(Failure::NoDir)), false)
    );
}

/// Where a frame drew `text` and its colour where the text has none of its own.
fn text_shape(out: &egui::FullOutput, text: &str) -> Option<(egui::Rect, egui::Color32)> {
    let mut shapes: Vec<&egui::Shape> = out.shapes.iter().map(|c| &c.shape).collect();
    while let Some(shape) = shapes.pop() {
        match shape {
            egui::Shape::Vec(v) => shapes.extend(v.iter()),
            egui::Shape::Text(t) if t.galley.text() == text => {
                return Some((t.galley.rect.translate(t.pos.to_vec2()), t.fallback_color))
            }
            _ => {}
        }
    }
    None
}

#[test]
fn the_saved_note_links_to_its_folder_and_goes_with_it() {
    use crate::model::export::ExportAction;
    use crate::ui::export::{act, ExportTab, Exports, Pick, SAVED_NOTE_S};

    let mut r = rig(example_account);
    let saved_in = r._dir.path().join("exports");
    let (app, ctx) = (&mut r.app, &r.ctx);
    // The folders the link opened, instead of a file manager.
    let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::<std::path::PathBuf>::new()));
    let seen = std::rc::Rc::clone(&opened);
    app.exports = Exports::new(Some(saved_in.clone()));
    app.exports.opener = Box::new(move |dir| {
        seen.borrow_mut().push(dir.to_path_buf());
        Ok(())
    });
    app.tab = Tab::Funds;
    let zh = texts(Lang::ZhCn);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(3200.0, 1200.0));
    let frame = |app: &mut TradingApp, time: f64, events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                events,
                ..Default::default()
            },
            |ctx| app.frame(ctx),
        )
    };
    let save = |app: &mut TradingApp, time: f64| {
        frame(app, time, vec![]);
        act(
            app,
            ctx,
            Pick::Export(ExportAction::SavePng),
            ExportTab::Funds,
            crate::ui::funds::export_sheet,
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        while app.exports.busy() {
            assert!(Instant::now() < deadline, "timed out waiting for the export");
            frame(app, time, vec![]);
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let click = |app: &mut TradingApp, time: f64, pos: egui::Pos2| {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(app, time, vec![egui::Event::PointerMoved(pos)]);
        frame(app, time, vec![button(true)]);
        frame(app, time, vec![button(false)]);
    };

    // Saved at 1 s: `打开目录` right of the note, on its line, a link without frame or fill.
    save(app, 1.0);
    let out = frame(app, 2.0, vec![]);
    let name = match app.exports.outcome() {
        Some(crate::ui::export::Outcome::Saved(path)) => path.file_name().unwrap().to_string_lossy().into_owned(),
        other => panic!("not saved: {other:?}"),
    };
    let (note, _) = text_shape(&out, &format!("已保存 {name}")).expect("the note");
    let (link, color) = text_shape(&out, zh.export_open_dir).expect("the link");
    assert!(
        link.left() > note.right()
            && link.left() - note.right() < 20.0
            && (link.center().y - note.center().y).abs() < 2.0,
        "{note:?} {link:?}"
    );
    assert_eq!(
        color,
        ctx.style().visuals.hyperlink_color,
        "the link colour, as the tables' symbols"
    );
    let (_, filled) = drawn_parts(out);
    let under = filled
        .iter()
        .filter(|r| r.contains(link.center()))
        .map(|r| r.area())
        .fold(f32::INFINITY, f32::min);
    assert!(
        under > 20.0 * link.area(),
        "no button behind the link: the smallest fill under it is {under}"
    );

    // A click opens the folder; the note stays.
    click(app, 3.0, link.center());
    assert_eq!(*opened.borrow(), std::slice::from_ref(&saved_in));
    assert!(text_shape(&frame(app, 3.1, vec![]), zh.export_open_dir).is_some());

    // Both go once the note's time is over (the pointer elsewhere).
    frame(app, 3.2, vec![egui::Event::PointerMoved(egui::pos2(5.0, 1_100.0))]);
    let gone = frame(app, 1.0 + SAVED_NOTE_S + 0.5, vec![]);
    assert!(text_shape(&gone, zh.export_open_dir).is_none() && text_shape(&gone, &format!("已保存 {name}")).is_none());

    // While the pointer is on the link they stay past their time, and go once it leaves.
    save(app, 20.0);
    let out = frame(app, 21.0, vec![]);
    let (link, _) = text_shape(&out, zh.export_open_dir).expect("the link of the second export");
    frame(app, 25.0, vec![egui::Event::PointerMoved(link.center())]);
    let held = frame(app, 20.0 + SAVED_NOTE_S + 5.0, vec![]);
    assert!(text_shape(&held, zh.export_open_dir).is_some(), "kept while hovered");
    frame(app, 36.0, vec![egui::Event::PointerMoved(egui::pos2(5.0, 1_100.0))]);
    let left = frame(app, 36.1, vec![]);
    assert!(
        text_shape(&left, zh.export_open_dir).is_none(),
        "gone once the pointer left"
    );
    assert_eq!(opened.borrow().len(), 1, "hovering opens nothing");
}

/// The texts of `shown`.
fn shown_texts(shown: &[(String, egui::Rect)]) -> Vec<String> {
    shown.iter().map(|(t, _)| t.clone()).collect()
}

#[test]
fn the_columns_hidden_are_kept_for_each_account_for_its_next_login() {
    use crate::model::column_store;
    use crate::model::columns::Table;
    const OTHER: &str = "A0010000002";

    let gw = start_gateway();
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    let file = column_store::file_in(dir.path());
    let ctx = egui::Context::default();
    let start = |file: Option<std::path::PathBuf>| {
        TradingApp::new(
            &ctx,
            uncached(AppConfig::for_test(|_| None, dir.path())),
            Default::default(),
            None,
        )
        .with_column_file(file)
    };
    let columns = |app: &TradingApp| (app.columns_account.clone(), app.hidden_columns.value());

    // A first run: no file yet, every column; each change is kept at once.
    let mut app = start(Some(file.clone()));
    assert_eq!(columns(&app), (None, String::new()));
    log_in(&mut app, &gw, &ca_file);
    assert_eq!(columns(&app), (Some(ACCOUNT.into()), String::new()));
    app.hidden_columns.set(Table::Positions, "weight", false);
    app.save_columns();
    app.hidden_columns.set(Table::Orders, "market", false);
    app.save_columns();
    assert_eq!(
        column_store::load(&file, ACCOUNT).hidden.value(),
        "orders.market,positions.weight"
    );
    // Logged out every column shows; another account starts with its own, none hidden.
    app.logout();
    assert_eq!(columns(&app), (None, String::new()));
    app.hidden_columns.set(Table::Funds, "used", false);
    app.save_columns();
    assert_eq!(
        column_store::load(&file, ACCOUNT).hidden.value(),
        "orders.market,positions.weight",
        "not logged in: nothing kept"
    );
    log_in_as(&mut app, &gw, &ca_file, OTHER);
    assert_eq!(columns(&app), (Some(OTHER.into()), String::new()));
    app.hidden_columns.set(Table::Plan, "traded", false);
    app.save_columns();
    app.logout();
    drop(app);

    // The next run: each account finds its own columns at its login.
    let mut app = start(Some(file.clone()));
    log_in(&mut app, &gw, &ca_file);
    assert_eq!(
        columns(&app),
        (Some(ACCOUNT.into()), "orders.market,positions.weight".into())
    );
    // Every column shown again takes the account out of the file; the other's list stays.
    app.hidden_columns.show_all(Table::Positions);
    app.hidden_columns.show_all(Table::Orders);
    app.save_columns();
    app.logout();
    log_in_as(&mut app, &gw, &ca_file, OTHER);
    assert_eq!(columns(&app), (Some(OTHER.into()), "plan.traded".into()));
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(!text.contains(ACCOUNT) && text.contains(OTHER), "{text}");
    app.logout();
    drop(app);

    // Without the file the columns are neither read nor written.
    let mut app = start(None);
    log_in_as(&mut app, &gw, &ca_file, OTHER);
    assert_eq!(columns(&app), (Some(OTHER.into()), String::new()));
    app.hidden_columns.set(Table::Notices, "time", false);
    app.save_columns();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
}

#[test]
fn a_remembered_login_saves_its_account_and_password_and_an_unticked_one_clears_the_password() {
    use kunlun_client::ConnState;

    use crate::config::EnvStore;
    use crate::update::envmerge::value_of;

    let gw = start_gateway();
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, &gw.ca_pem).unwrap();
    let env = dir.path().join(".env");
    let before = "# mine\nKUNLUN_GUI_LANG=zh-CN\n";
    std::fs::write(&env, before).unwrap();
    let ctx = egui::Context::default();
    let mut app = login_app(&ctx, dir.path(), &gw.addr, &ca_file, &[], None);
    app.cfg.env_store = EnvStore::EnvFile(env.clone());
    assert!(!app.login.remember, "unticked while the settings give no password");
    assert!(frame_texts(&ctx, &mut app).contains(&"记住账户密码".to_string()));

    // A rejected password is never saved.
    app.login.remember = true;
    app.login.password = "wrong".into();
    app.start_login();
    wait_until(&mut app, "the rejected login", |a| {
        matches!(a.conn, Conn::Idle) && a.login.error.is_some()
    });
    assert_eq!(std::fs::read_to_string(&env).unwrap(), before);

    // A successful login with the box ticked saves both; other lines stay.
    app.login.password = PASSWORD.into();
    app.start_login();
    wait_until(&mut app, "the login", |a| {
        a.session().is_some_and(|s| s.state() == ConnState::LoggedIn)
    });
    let text = std::fs::read_to_string(&env).unwrap();
    assert!(text.starts_with(before), "{text}");
    assert_eq!(
        (
            value_of(&text, "KUNLUN_ACCOUNT").as_deref(),
            value_of(&text, "KUNLUN_PASSWORD").as_deref()
        ),
        (Some(ACCOUNT), Some(PASSWORD))
    );
    assert_eq!(
        (app.cfg.account.as_str(), app.cfg.password.as_str()),
        (ACCOUNT, PASSWORD)
    );
    app.logout();
    assert_eq!(
        app.login.password, PASSWORD,
        "the saved password is put back after a logout"
    );

    // Unticked, the next successful login clears the saved password and keeps the account.
    app.login.remember = false;
    app.start_login();
    wait_until(&mut app, "the second login", |a| {
        a.session().is_some_and(|s| s.state() == ConnState::LoggedIn)
    });
    let text = std::fs::read_to_string(&env).unwrap();
    assert_eq!(
        (
            value_of(&text, "KUNLUN_ACCOUNT").as_deref(),
            value_of(&text, "KUNLUN_PASSWORD").as_deref()
        ),
        (Some(ACCOUNT), Some(""))
    );
    assert!(!app.cfg.password.is_set());
    app.logout();
    assert!(app.login.password.is_empty(), "no saved password to put back");

    // Where the settings cannot be written, the box starts unticked and nothing is created.
    let other = tempfile::tempdir().unwrap();
    let mut app = login_app(&ctx, other.path(), &gw.addr, &ca_file, &[], None);
    assert!(!app.cfg.env_store.can_save() && !app.login.remember);
    app.login.remember = true;
    app.start_login();
    wait_until(&mut app, "the login without a .env", |a| {
        a.session().is_some_and(|s| s.state() == ConnState::LoggedIn)
    });
    assert!(!other.path().join(".env").exists());
}

/// The colour of the extra lines the tests of the chart's extra layer ask for.
const EXTRA_RGB: [u8; 3] = [10, 200, 30];

/// What one frame of the chart drew: the shapes in all, the horizontal line segments in the extra
/// colour (height, left and right end), the boxes filled with it, every text, and the triangles
/// of a label whose price lies off the plot.
#[derive(Debug, Default)]
struct ExtraDrawn {
    shapes: usize,
    segments: Vec<(f32, f32, f32)>,
    boxes: Vec<egui::Rect>,
    texts: Vec<(String, egui::Rect)>,
    triangles: usize,
}

fn extra_drawn(ctx: &egui::Context, app: &mut TradingApp) -> ExtraDrawn {
    fn flatten(shape: egui::Shape, into: &mut Vec<egui::Shape>) {
        match shape {
            egui::Shape::Vec(v) => v.into_iter().for_each(|s| flatten(s, into)),
            s => into.push(s),
        }
    }
    let color = egui::Color32::from_rgb(EXTRA_RGB[0], EXTRA_RGB[1], EXTRA_RGB[2]);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let out = session_frame(
        ctx,
        app,
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
    );
    let mut shapes = Vec::new();
    for clipped in out.shapes {
        flatten(clipped.shape, &mut shapes);
    }
    let mut drawn = ExtraDrawn {
        shapes: shapes.len(),
        ..Default::default()
    };
    for shape in shapes {
        match shape {
            egui::Shape::LineSegment { points, stroke } if points[0].y == points[1].y && stroke.color == color => {
                drawn
                    .segments
                    .push((points[0].y, points[0].x.min(points[1].x), points[0].x.max(points[1].x)));
            }
            egui::Shape::Rect(r) if r.fill == color => drawn.boxes.push(r.rect),
            egui::Shape::Text(t) => drawn.texts.push((
                t.galley.text().to_string(),
                egui::Rect::from_min_size(t.pos, t.galley.size()),
            )),
            egui::Shape::Path(p) if p.fill == crate::theme::ORDER_LABEL_TEXT && p.points.len() == 3 => {
                drawn.triangles += 1;
            }
            _ => {}
        }
    }
    drawn
}

/// A window with a year of bars in `600519` and a long position of 28 lots there with a buy order,
/// the chart drawn once.
fn extra_scene(dir: &std::path::Path) -> (egui::Context, TradingApp) {
    let ctx = egui::Context::default();
    let mut app = TradingApp::new(
        &ctx,
        uncached(AppConfig::for_test(|_| None, dir)),
        Default::default(),
        None,
    );
    let t = now_us();
    let req = app.chart.follow(Some("600519".into()), MD_DAY, t).unwrap();
    let loaded = kunlun_client::BarsCollection {
        bars: a_year_of_bars(),
        pages: 14,
        end: kunlun_client::BarsEnd::Complete,
        result: 0,
        reject_code: 0,
        next_cursor_us: 0,
    };
    assert!(app.chart.on_loaded(&req, Ok(loaded), t));
    extra_drawn(&ctx, &mut app);
    let scale = app.chart_plot.expect("the plot was drawn");
    let mid = ((scale.lo + scale.hi) * 50.0).round() as i64;
    app.positions.snapshots = vec![held("600519", 2_800, mid)];
    app.orders.on_order_sent(
        9_001,
        &NewOrderRequest::limit(Market::CnA, "600519", Side::Buy, px(mid + 500), 300),
        now_us(),
    );
    (ctx, app)
}

fn extra_line(symbol: &str, cents: i64, label: &str, dashed: bool) -> crate::model::extra_layer::ExtraLine {
    crate::model::extra_layer::ExtraLine {
        symbol: symbol.into(),
        price: px(cents),
        label: label.into(),
        rgb: EXTRA_RGB,
        dashed,
    }
}

#[test]
fn extra_layer_is_empty_by_default_and_the_chart_draws_the_same_shapes() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut app) = extra_scene(dir.path());
    assert!(app.chart_extra.is_empty() && app.row_marks.is_empty());
    // The layout settles over a few frames.
    for _ in 0..3 {
        extra_drawn(&ctx, &mut app);
    }
    let untouched = extra_drawn(&ctx, &mut app);
    app.chart_extra = Default::default();
    app.chart_extra.set(Vec::new());
    let cleared = extra_drawn(&ctx, &mut app);
    assert_eq!(untouched.shapes, cleared.shapes);
    assert!(untouched.segments.is_empty() && untouched.boxes.is_empty());
    // The shapes of the position, order and bars scene measured once.
    assert_eq!(untouched.shapes, EXTRA_SCENE_SHAPES, "{untouched:?}");
}

/// The shapes the chart of [`extra_scene`] draws.
const EXTRA_SCENE_SHAPES: usize = 887;

#[test]
fn an_extra_line_adds_a_line_and_a_label_only_for_its_symbol() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut app) = extra_scene(dir.path());
    for _ in 0..3 {
        extra_drawn(&ctx, &mut app);
    }
    let base = extra_drawn(&ctx, &mut app);
    let scale = app.chart_plot.expect("the plot was drawn");
    let (plot, lo, hi) = (scale.rect, scale.lo, scale.hi);
    let y_of = |cents: i64| plot.bottom() - ((cents as f64 / 100.0 - lo) / (hi - lo)) as f32 * plot.height();
    let at = ((lo + hi) * 50.0).round() as i64 - ((hi - lo) * 10.0) as i64;

    // A solid line across the plot at its price, its label in a box of its colour at the left end.
    app.chart_extra.set(vec![extra_line("600519", at, "止损 solid", false)]);
    let solid = extra_drawn(&ctx, &mut app);
    let [(y, left, right)] = solid.segments[..] else {
        panic!("one line: {solid:?}")
    };
    assert!(
        (y - y_of(at)).abs() < 0.5 && left == plot.left() && right == plot.right(),
        "{solid:?} in {plot:?}"
    );
    let [label_box] = solid.boxes[..] else {
        panic!("one box: {solid:?}")
    };
    assert!(label_box.left() - plot.left() < 8.0 && (label_box.center().y - y).abs() < 1.0);
    assert!(
        solid
            .texts
            .iter()
            .any(|(t, r)| t == "止损 solid" && label_box.contains_rect(*r)),
        "{solid:?}"
    );
    assert_eq!(solid.triangles, base.triangles, "the price is on the plot: no arrow");
    assert_eq!(
        (app.chart_plot.unwrap().lo, app.chart_plot.unwrap().hi),
        (lo, hi),
        "the price range stays"
    );

    // Dashed, the line is many pieces at one height, all of its colour.
    app.chart_extra.set(vec![extra_line("600519", at, "目标 dashed", true)]);
    let dashed = extra_drawn(&ctx, &mut app);
    assert!(dashed.segments.len() > 10, "{dashed:?}");
    assert!(dashed.segments.iter().all(|(y, ..)| (y - y_of(at)).abs() < 0.5));
    assert_eq!(dashed.boxes.len(), 1);

    // Another symbol's line is not drawn on this chart.
    app.chart_extra.set(vec![extra_line("000001", at, "other", false)]);
    let other = extra_drawn(&ctx, &mut app);
    assert_eq!(other.shapes, base.shapes);
    assert!(other.segments.is_empty() && other.boxes.is_empty());

    // Two labels at about one height do not cover each other.
    app.chart_extra.set(vec![
        extra_line("600519", at, "first", false),
        extra_line("600519", at + 1, "second", false),
    ]);
    let two = extra_drawn(&ctx, &mut app);
    let [one, two_box] = two.boxes[..] else {
        panic!("two boxes: {two:?}")
    };
    assert!(
        !one.intersects(two_box) && two_box.left() > one.right(),
        "{one:?} {two_box:?}"
    );

    // Cleared, the chart is as before.
    app.chart_extra.set(Vec::new());
    assert_eq!(extra_drawn(&ctx, &mut app).shapes, base.shapes);
}

#[test]
fn an_extra_line_outside_the_plot_shows_an_arrow_label_and_no_line() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut app) = extra_scene(dir.path());
    for _ in 0..3 {
        extra_drawn(&ctx, &mut app);
    }
    let base = extra_drawn(&ctx, &mut app);
    let scale = app.chart_plot.expect("the plot was drawn");
    let (plot, hi, lo) = (scale.rect, scale.hi, scale.lo);
    for (cents, above) in [
        ((hi * 100.0) as i64 + 20_000, true),
        ((lo * 100.0) as i64 - 20_000, false),
    ] {
        app.chart_extra.set(vec![extra_line("600519", cents, "out", true)]);
        let out = extra_drawn(&ctx, &mut app);
        assert!(out.segments.is_empty(), "no line outside the plot: {out:?}");
        let [label_box] = out.boxes[..] else {
            panic!("one box: {out:?}")
        };
        assert!(
            label_box.left() - plot.left() < 8.0
                && if above {
                    (label_box.top() - plot.top()).abs() < 1.0
                } else {
                    (plot.bottom() - label_box.bottom()).abs() < 1.0
                },
            "{label_box:?} in {plot:?}"
        );
        assert_eq!(out.triangles, base.triangles + 1, "the arrow towards the price");
        assert_eq!(
            (app.chart_plot.unwrap().lo, app.chart_plot.unwrap().hi),
            (lo, hi),
            "the price range stays"
        );
    }
}

/// An account holding `600519` with a buy order of another terminal, in the window's orders and
/// positions tabs.
fn marked_rig() -> Rig {
    let mut r = rig(|s| {
        example_account(s);
        s.extra_orders = vec![other_order(920, "600519", Side::Buy, 100, 171_000, OrdStatus::New)];
    });
    // The status bar says how the instrument master's reading went: settled before anything is
    // compared.
    let end = std::time::Instant::now() + Duration::from_secs(20);
    while !r.app.instruments.not_served() {
        run_frame(&r.ctx, &mut r.app, vec![]);
        std::thread::sleep(Duration::from_millis(5));
        assert!(std::time::Instant::now() < end, "no answer about the instrument master");
    }
    r
}

fn row_mark(glyph: &'static str, hover: &str) -> crate::model::row_marks::RowMark {
    crate::model::row_marks::RowMark {
        glyph,
        rgb: [200, 60, 50],
        hover: hover.into(),
    }
}

/// The texts of a frame with where they are, without the clock (which changes with the second)
/// and the texts that have no place.
fn steady_texts(shown: Vec<(String, egui::Rect)>) -> Vec<(String, egui::Rect)> {
    shown
        .into_iter()
        .filter(|(t, r)| r.is_finite() && !t.starts_with("20"))
        .collect()
}

#[test]
fn empty_row_marks_leave_the_positions_table_as_it_was() {
    let mut r = marked_rig();
    let (app, ctx) = (&mut r.app, &r.ctx);
    wait_until(app, "the order", |a| a.orders.find(920).is_some());
    app.tab = Tab::Positions;
    let before = steady_texts(settled_frame(ctx, app));
    assert!(before.iter().any(|(t, _)| t.contains("600519")), "{before:?}");
    app.row_marks.set(Default::default());
    app.chart_extra.set(Vec::new());
    assert_eq!(steady_texts(settled_frame(ctx, app)), before);
}

#[test]
fn a_row_mark_adds_one_label_next_to_the_symbol_in_the_positions() {
    use std::collections::BTreeMap;
    let mut r = marked_rig();
    let (app, ctx) = (&mut r.app, &r.ctx);
    wait_until(app, "the order", |a| a.orders.find(920).is_some());
    ctx.style_mut(|s| s.interaction.tooltip_delay = 0.0);
    app.tab = Tab::Positions;
    let before = steady_texts(settled_frame(ctx, app));
    app.row_marks.set(BTreeMap::from([(
        "600519".to_string(),
        row_mark("她", "position mark"),
    )]));
    let after = steady_texts(settled_frame(ctx, app));
    let marks: Vec<&(String, egui::Rect)> = after.iter().filter(|(t, _)| t == "她").collect();
    let [(_, glyph)] = marks[..] else {
        panic!("one mark: {after:?}")
    };
    assert_eq!(after.len(), before.len() + 1, "only the mark is new: {after:?}");
    // The mark sits right of the symbol's text, on its line.
    let symbol = after
        .iter()
        .find(|(t, r)| {
            t.contains("600519") && (r.center().y - glyph.center().y).abs() < 6.0 && r.right() <= glyph.left()
        })
        .unwrap_or_else(|| panic!("the symbol left of the mark {glyph:?}: {after:?}"));
    assert!(glyph.left() - symbol.1.right() < 24.0, "{glyph:?} beside {symbol:?}");
    // Its text shows on hover.
    run_frame(ctx, app, vec![egui::Event::PointerMoved(glyph.center())]);
    let hovered = run_frame(ctx, app, vec![egui::Event::PointerMoved(glyph.center())]);
    assert!(hovered.iter().any(|(t, _)| t == "position mark"), "{hovered:?}");
    // The orders table has none.
    app.tab = Tab::Orders;
    let orders = steady_texts(settled_frame(ctx, app));
    assert!(!orders.iter().any(|(t, _)| t == "她"), "{orders:?}");
}

#[test]
fn a_host_tab_comes_first_selects_like_the_others_and_is_absent_without_a_host() {
    use crate::model::host_tab::HostTab;
    let mut r = marked_rig();
    let (app, ctx) = (&mut r.app, &r.ctx);
    wait_until(app, "the order", |a| a.orders.find(920).is_some());
    let t = texts(app.lang());
    let plain = steady_texts(settled_frame(ctx, app));
    assert!(!plain.iter().any(|(s, _)| s == "host"), "{plain:?}");
    app.select_host_tab();
    assert!(!app.host_tab_selected(), "nothing to select without a host");

    app.host_tab = Some(HostTab {
        title: "host".into(),
        alert: true,
    });
    let shown = steady_texts(settled_frame(ctx, app));
    assert_eq!(shown.len(), plain.len() + 1, "only the title is new: {shown:?}");
    let host = drawn_rect(&shown, "host");
    for other in [t.tab_funds, t.tab_log] {
        let r = drawn_rect(&shown, other);
        assert!(
            (host.center().y - r.center().y).abs() < 2.0,
            "{other} on the bar's line"
        );
        assert!(host.right() <= r.left(), "the host's tab before {other}");
    }

    // Clicking it selects it; the bar's own content is left for the host to draw.
    let selected = steady_texts(click_at(ctx, app, host.center()));
    assert!(app.host_tab_selected());
    assert!(selected.len() < shown.len(), "the orders table is gone: {selected:?}");
    let log = drawn_rect(&selected, t.tab_log);
    click_at(ctx, app, log.center());
    assert!(!app.host_tab_selected(), "another tab takes the place");
    app.select_host_tab();
    assert!(app.host_tab_selected());

    // A host that takes its tab away leaves the orders selected and the bar as it was.
    app.host_tab = None;
    let back = steady_texts(settled_frame(ctx, app));
    assert!(!app.host_tab_selected());
    assert_eq!(back, plain);

    // A new session starts in the host's tab, and in the orders without one.
    app.host_tab = Some(HostTab::default());
    app.logout();
    assert!(
        app.host_tab_selected(),
        "the session after a logout starts in the host's tab"
    );
    app.host_tab = None;
    app.logout();
    assert_eq!(app.tab, Tab::Orders);
}

#[test]
fn a_host_brand_takes_the_place_of_the_logo_and_name_on_the_login_screen() {
    use crate::model::brand::Brand;
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = TradingApp::new(
        &ctx,
        uncached(AppConfig::for_test(|_| None, dir.path())),
        Default::default(),
        None,
    );
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1360.0, 860.0));
    let run = |app: &mut TradingApp| {
        drawn(&ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| app.frame(ctx),
        ))
        .0
    };
    let t = texts(app.lang());
    run(&mut app);
    let plain = run(&mut app);
    assert!(drawn_at(&plain, t.app_title).is_some(), "{plain:?}");
    assert!(drawn_at(&plain, "host name").is_none());

    app.brand = Some(Brand {
        name: "host name".into(),
        logo_png: crate::ui::logo::ICON_PNG,
    });
    run(&mut app);
    let branded = run(&mut app);
    assert!(drawn_at(&branded, "host name").is_some(), "{branded:?}");
    assert!(drawn_at(&branded, t.app_title).is_none(), "{branded:?}");
    assert_eq!(
        branded.len(),
        plain.len(),
        "the name takes the place of the App's, nothing else changes"
    );
}

/// The colours of the objects the tests of the chart's object layer draw, one each.
const OBJECT_BACK: [u8; 4] = [11, 222, 33, 255];
const OBJECT_HLINE: [u8; 4] = [12, 221, 34, 255];
const OBJECT_VLINE: [u8; 4] = [13, 220, 35, 255];
const OBJECT_TREND: [u8; 4] = [14, 219, 36, 255];
const OBJECT_RECT: [u8; 4] = [15, 218, 37, 255];
const OBJECT_TEXT: [u8; 4] = [16, 217, 38, 255];
const OBJECT_LABELLED: [u8; 4] = [17, 216, 39, 255];

fn object_color(rgba: [u8; 4]) -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(rgba[0], rgba[1], rgba[2], rgba[3])
}

/// The shapes of one frame of the chart in drawing order, nested ones flattened.
fn chart_shapes(ctx: &egui::Context, app: &mut TradingApp) -> Vec<egui::Shape> {
    fn flatten(shape: egui::Shape, into: &mut Vec<egui::Shape>) {
        match shape {
            egui::Shape::Vec(v) => v.into_iter().for_each(|s| flatten(s, into)),
            s => into.push(s),
        }
    }
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let out = session_frame(
        ctx,
        app,
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
    );
    let mut shapes = Vec::new();
    for clipped in out.shapes {
        flatten(clipped.shape, &mut shapes);
    }
    shapes
}

/// The scene of [`extra_scene`] drawn until its layout has settled, and the base frame's shapes.
fn object_scene(dir: &std::path::Path) -> (egui::Context, TradingApp, Vec<egui::Shape>) {
    let (ctx, mut app) = extra_scene(dir);
    for _ in 0..3 {
        chart_shapes(&ctx, &mut app);
    }
    let base = chart_shapes(&ctx, &mut app);
    (ctx, app, base)
}

fn chart_object(id: u64, geometry: Geometry, rgba: [u8; 4]) -> ChartObject {
    ChartObject {
        id,
        symbol: "600519".into(),
        geometry,
        style: ObjectStyle {
            rgba,
            width: 1,
            line: LineStyle::Solid,
            fill: false,
            fill_alpha: 90,
            background: false,
        },
        label: None,
        show_price: false,
        selectable: true,
    }
}

/// The bar `back` bars before the newest one as an anchor at `cents`.
fn object_anchor(app: &TradingApp, back: usize, cents: i64) -> ObjectAnchor {
    let bars = &app.chart.bars;
    ObjectAnchor {
        time_us: bars[bars.len() - back].bar_end_us,
        price: px(cents),
    }
}

/// The price at the middle of the plot in cents.
fn middle_cents(app: &TradingApp) -> i64 {
    let scale = app.chart_plot.expect("the plot was drawn");
    ((scale.lo + scale.hi) * 50.0).round() as i64
}

/// Where in `shapes` the first one that `is` holds is.
fn first_where(shapes: &[egui::Shape], what: &str, is: impl Fn(&egui::Shape) -> bool) -> usize {
    shapes
        .iter()
        .position(is)
        .unwrap_or_else(|| panic!("no shape for {what} in {} shapes", shapes.len()))
}

fn is_segment_of(shape: &egui::Shape, rgba: [u8; 4]) -> bool {
    matches!(shape, egui::Shape::LineSegment { stroke, .. } if stroke.color == object_color(rgba))
}

fn is_outline_of(shape: &egui::Shape, rgba: [u8; 4]) -> bool {
    matches!(shape, egui::Shape::Path(p) if p.stroke.color == egui::epaint::ColorMode::Solid(object_color(rgba)))
}

fn is_text(shape: &egui::Shape, text: &str) -> bool {
    matches!(shape, egui::Shape::Text(t) if t.galley.text() == text)
}

#[test]
fn an_empty_object_layer_leaves_the_chart_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut app, base) = object_scene(dir.path());
    assert!(app.chart_objects.is_empty());
    assert_eq!(base.len(), EXTRA_SCENE_SHAPES, "the shapes of the scene without a host");
    // What the chart itself drew: its lines, boxes and paths, not the panels around it, whose
    // heights still move by a fraction of a pixel from frame to frame.
    let chart = app.screenshots.chart_rect.expect("the chart was drawn");
    let drawn = |shapes: &[egui::Shape]| {
        let inside: Vec<String> = shapes
            .iter()
            .filter(|s| match s {
                egui::Shape::Rect(r) => chart.contains_rect(r.rect),
                egui::Shape::LineSegment { points, .. } => points.iter().all(|p| chart.contains(*p)),
                egui::Shape::Path(p) => p.points.iter().all(|p| chart.contains(*p)),
                _ => false,
            })
            .map(|s| format!("{s:?}"))
            .collect();
        (shapes.len(), inside)
    };
    let same = |app: &mut TradingApp| drawn(&chart_shapes(&ctx, app)) == drawn(&base);
    app.chart_objects = Default::default();
    app.chart_objects.set(Vec::new());
    assert!(same(&mut app), "set empty");
    // A tool, a selection and the claim draw nothing by themselves.
    app.chart_objects.set_tool(Some(DrawTool::Trend));
    app.chart_objects.select(Some(3));
    app.chart_objects.set_claimed_secondary(true);
    assert!(same(&mut app), "a tool and a selection");
    // Objects of another symbol are not drawn on this chart.
    app.chart_objects.set_tool(None);
    app.chart_objects.set(vec![ChartObject {
        symbol: "000001".into(),
        ..chart_object(
            1,
            Geometry::HLine {
                price: px(middle_cents(&app)),
            },
            OBJECT_HLINE,
        )
    }]);
    assert!(same(&mut app), "another symbol");
    app.chart_objects.set(Vec::new());
    assert!(same(&mut app), "cleared");
}

#[test]
fn each_kind_of_object_is_drawn_on_its_layer() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut app, base) = object_scene(dir.path());
    let mid = middle_cents(&app);
    // A tenth of the plot's half height, in cents: every object stays on the plot.
    let scale = app.chart_plot.expect("the plot was drawn");
    let unit = ((scale.hi - scale.lo) * 5.0).round() as i64;
    let (low, high) = (mid - 6 * unit, mid + 6 * unit);
    let filled = ChartObject {
        style: ObjectStyle {
            fill: true,
            background: true,
            ..chart_object(0, Geometry::HLine { price: px(mid) }, OBJECT_BACK).style
        },
        ..chart_object(
            1,
            Geometry::Rect {
                a: object_anchor(&app, 30, low),
                b: object_anchor(&app, 10, high),
            },
            OBJECT_BACK,
        )
    };
    let mut labelled = chart_object(
        7,
        Geometry::HLine {
            price: px(mid - 8 * unit),
        },
        OBJECT_LABELLED,
    );
    labelled.label = Some("OVERLAY".into());
    labelled.show_price = true;
    app.chart_objects.set(vec![
        filled,
        chart_object(
            2,
            Geometry::HLine {
                price: px(mid + 2 * unit),
            },
            OBJECT_HLINE,
        ),
        chart_object(
            3,
            Geometry::VLine {
                time_us: object_anchor(&app, 20, mid).time_us,
            },
            OBJECT_VLINE,
        ),
        chart_object(
            4,
            Geometry::Trend {
                a: object_anchor(&app, 25, low),
                b: object_anchor(&app, 15, high),
                ray_left: false,
                ray_right: false,
            },
            OBJECT_TREND,
        ),
        chart_object(
            5,
            Geometry::Rect {
                a: object_anchor(&app, 28, mid - 4 * unit),
                b: object_anchor(&app, 12, mid + 4 * unit),
            },
            OBJECT_RECT,
        ),
        chart_object(
            6,
            Geometry::Text {
                at: object_anchor(&app, 22, mid),
                text: "memo".into(),
                size: 13,
                align: TextAlign::BottomLeft,
                boxed: false,
            },
            OBJECT_TEXT,
        ),
        labelled,
    ]);
    let shapes = chart_shapes(&ctx, &mut app);
    // The landmarks: the candles' bodies, the order line and the label of the EC line.
    let candle_colors: Vec<egui::Color32> = [true, false]
        .into_iter()
        .flat_map(|rose| {
            [None, Some(Tone::Normal), Some(Tone::Heavy), Some(Tone::Light)]
                .into_iter()
                .flat_map(move |tone| [true, false].map(|dark| crate::theme::candle(rose, tone, dark)))
        })
        .collect();
    let is_candle = |s: &egui::Shape| matches!(s, egui::Shape::Rect(r) if candle_colors.contains(&r.fill));
    let first_candle = first_where(&shapes, "a candle", is_candle);
    let last_candle = shapes.iter().rposition(is_candle).expect("candles");
    let cost_line = first_where(&shapes, "the EC line", |s| {
        matches!(s, egui::Shape::LineSegment { stroke, points }
            if [true, false].map(crate::theme::cost_line).contains(&stroke.color) && points[0].y == points[1].y)
    });
    let cost_label = first_where(
        &shapes,
        "the EC label",
        |s| matches!(s, egui::Shape::Text(t) if t.galley.text().starts_with("EC ")),
    );
    // The background object is under the candles: its fill and its outline.
    let back_fill = first_where(
        &shapes,
        "the filled rectangle",
        |s| matches!(s, egui::Shape::Rect(r) if r.fill == object_color([11, 222, 33, 90])),
    );
    let back_outline = first_where(&shapes, "its outline", |s| is_outline_of(s, OBJECT_BACK));
    assert!(
        back_fill < back_outline && back_outline < first_candle,
        "{back_fill} {back_outline} {first_candle}"
    );
    // The others are over the candles, under the cost line, in the order they were set.
    let front: Vec<usize> = [
        first_where(&shapes, "the horizontal line", |s| is_segment_of(s, OBJECT_HLINE)),
        first_where(&shapes, "the vertical line", |s| is_segment_of(s, OBJECT_VLINE)),
        first_where(&shapes, "the trend line", |s| is_segment_of(s, OBJECT_TREND)),
        first_where(&shapes, "the rectangle", |s| is_outline_of(s, OBJECT_RECT)),
        first_where(&shapes, "the text", |s| is_text(s, "memo")),
    ]
    .to_vec();
    assert!(front.windows(2).all(|w| w[0] < w[1]), "in the order set: {front:?}");
    assert!(
        last_candle < front[0] && front[4] < cost_line,
        "over the candles {last_candle}, under the cost line {cost_line}: {front:?}"
    );
    // The label and the price box are over the cost lines' labels.
    let label = first_where(&shapes, "the label", |s| is_text(s, "OVERLAY"));
    let price_box = first_where(
        &shapes,
        "the price box",
        |s| matches!(s, egui::Shape::Text(t) if t.galley.text() == crate::model::input::cna_price(px(mid - 8 * unit)).to_string()),
    );
    assert!(
        cost_label < label && cost_label < price_box,
        "{cost_label} {label} {price_box}"
    );
    // The line the label belongs to lies with the others, under the cost line.
    let labelled_line = first_where(&shapes, "the labelled line", |s| is_segment_of(s, OBJECT_LABELLED));
    assert!(last_candle < labelled_line && labelled_line < cost_line);
    // Without them the chart is as before, and they never changed the price range.
    let range = app.chart_plot.map(|p| (p.lo, p.hi));
    app.chart_objects.set(Vec::new());
    assert_eq!(chart_shapes(&ctx, &mut app).len(), base.len());
    assert_eq!(app.chart_plot.map(|p| (p.lo, p.hi)), range);
}

#[test]
fn an_object_before_the_first_day_is_not_drawn_and_a_price_off_the_plot_has_an_arrow_and_no_line() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut app, base) = object_scene(dir.path());
    let mid = middle_cents(&app);
    let before = app.chart.bars[0].bar_end_us - 30 * 86_400_000_000;
    let early = ObjectAnchor {
        time_us: before,
        price: px(mid),
    };
    app.chart_objects.set(vec![
        chart_object(1, Geometry::VLine { time_us: before }, OBJECT_VLINE),
        chart_object(
            2,
            Geometry::Trend {
                a: early,
                b: object_anchor(&app, 10, mid),
                ray_left: true,
                ray_right: true,
            },
            OBJECT_TREND,
        ),
        chart_object(
            3,
            Geometry::Rect {
                a: early,
                b: object_anchor(&app, 10, mid),
            },
            OBJECT_RECT,
        ),
    ]);
    assert_eq!(chart_shapes(&ctx, &mut app).len(), base.len());
    // A horizontal line far above the plot: no line, its price and a triangle at the top edge.
    let scale = app.chart_plot.expect("the plot was drawn");
    let above = (scale.hi * 100.0) as i64 + 20_000;
    app.chart_objects.set(vec![chart_object(
        4,
        Geometry::HLine { price: px(above) },
        OBJECT_HLINE,
    )]);
    let shapes = chart_shapes(&ctx, &mut app);
    assert!(!shapes.iter().any(|s| is_segment_of(s, OBJECT_HLINE)));
    let price = crate::model::input::cna_price(px(above)).to_string();
    assert!(shapes.iter().any(|s| is_text(s, &price)));
    let triangles = |shapes: &[egui::Shape]| {
        shapes
            .iter()
            .filter(|s| matches!(s, egui::Shape::Path(p) if p.points.len() == 3))
            .count()
    };
    assert_eq!(triangles(&shapes), triangles(&base) + 1);
    assert_eq!(
        (app.chart_plot.unwrap().lo, app.chart_plot.unwrap().hi),
        (scale.lo, scale.hi)
    );
}

#[test]
fn the_draft_and_the_handles_are_not_in_a_screenshot() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut app, base) = object_scene(dir.path());
    let mid = middle_cents(&app);
    let scale = app.chart_plot.expect("the plot was drawn");
    let unit = ((scale.hi - scale.lo) * 5.0).round() as i64;
    let stored = chart_object(
        1,
        Geometry::Rect {
            a: object_anchor(&app, 30, mid - 4 * unit),
            b: object_anchor(&app, 10, mid + 4 * unit),
        },
        OBJECT_RECT,
    );
    app.chart_objects.set(vec![stored.clone()]);
    app.chart_objects.select(Some(1));
    let drafted = ChartObject {
        style: ObjectStyle {
            rgba: OBJECT_TREND,
            ..stored.style
        },
        ..stored.clone()
    };
    app.chart_objects.set_preview(Some(drafted));
    let handles = |shapes: &[egui::Shape]| {
        shapes
            .iter()
            .filter(|s| matches!(s, egui::Shape::Rect(r) if r.rect.size() == egui::Vec2::splat(7.0)))
            .count()
    };
    let editing = chart_shapes(&ctx, &mut app);
    assert!(editing.iter().any(|s| is_outline_of(s, OBJECT_TREND)));
    assert_eq!(handles(&editing), 8, "four handles, each a square and its frame");
    crate::ui::screenshot::pick(&mut app, ShotTarget::Chart, ShotAction::Copy, &ctx);
    assert!(app.screenshots.busy());
    let shot = chart_shapes(&ctx, &mut app);
    assert_eq!(handles(&shot), 0);
    assert!(!shot.iter().any(|s| is_outline_of(s, OBJECT_TREND)));
    assert!(
        shot.iter().any(|s| is_outline_of(s, OBJECT_RECT)),
        "the stored object is drawn"
    );
    assert!(shot.len() > base.len());
}

thread_local! {
    /// The time the frames of [`pointer_frame`] carry, in seconds; egui counts a click as a double
    /// or a triple click by the time between clicks.
    static POINTER_CLOCK: std::cell::Cell<f64> = const { std::cell::Cell::new(100.0) };
}

/// Lets `seconds` go by before the next frame of [`pointer_frame`].
fn pointer_wait(seconds: f64) {
    POINTER_CLOCK.with(|c| c.set(c.get() + seconds));
}

/// One frame of the chart scene with `events` of the pointer or keys, 50 ms after the last.
fn pointer_frame(ctx: &egui::Context, app: &mut TradingApp, events: Vec<egui::Event>) {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    pointer_wait(0.05);
    let _ = session_frame(
        ctx,
        app,
        egui::RawInput {
            screen_rect: Some(screen),
            time: Some(POINTER_CLOCK.with(std::cell::Cell::get)),
            events,
            ..Default::default()
        },
    );
}

/// The screen point of the bar `back` bars before the newest at `cents`, from where the chart
/// drew its plot in the last frame.
fn object_point(app: &TradingApp, back: usize, cents: i64) -> egui::Pos2 {
    let p = app
        .chart_objects
        .projection()
        .expect("the chart was drawn with something in the object layer");
    let bar = app.chart.bars[app.chart.bars.len() - back].bar_end_us;
    let pos = p.axis.bar_center(bar).expect("the bar is on the axis");
    let x = p.plot[0] + ((pos - p.from) * p.px_per_minute) as f32;
    let y = p.plot[3] - ((cents as f64 / 100.0 - p.lo) / (p.hi - p.lo)) as f32 * (p.plot[3] - p.plot[1]);
    egui::pos2(x, y)
}

fn pointer_to(pos: egui::Pos2) -> egui::Event {
    egui::Event::PointerMoved(pos)
}

fn pointer_button(pos: egui::Pos2, button: egui::PointerButton, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

/// The left button pressed at `from`, dragged in two steps to `to` and released there.
fn drag_pointer(ctx: &egui::Context, app: &mut TradingApp, from: egui::Pos2, to: egui::Pos2) {
    let left = egui::PointerButton::Primary;
    pointer_frame(ctx, app, vec![pointer_to(from)]);
    pointer_frame(ctx, app, vec![pointer_button(from, left, true)]);
    pointer_frame(ctx, app, vec![pointer_to(from + (to - from) * 0.5)]);
    pointer_frame(ctx, app, vec![pointer_to(to)]);
    pointer_frame(ctx, app, vec![pointer_button(to, left, false)]);
}

/// A point of the plot well above the middle, `back` bars before the newest: nothing is there.
fn empty_point(app: &TradingApp, back: usize) -> egui::Pos2 {
    let scale = app.chart_plot.expect("the plot was drawn");
    object_point(app, back, ((scale.lo + 0.85 * (scale.hi - scale.lo)) * 100.0) as i64)
}

/// The scene with a horizontal line at the middle price and a rectangle, and where each is.
fn drawing_scene(dir: &std::path::Path) -> (egui::Context, TradingApp, i64) {
    let (ctx, mut app, _) = object_scene(dir);
    let mid = middle_cents(&app);
    let scale = app.chart_plot.expect("the plot was drawn");
    let unit = ((scale.hi - scale.lo) * 5.0).round() as i64;
    let rect = chart_object(
        2,
        Geometry::Rect {
            a: object_anchor(&app, 40, mid - 6 * unit),
            b: object_anchor(&app, 30, mid - 3 * unit),
        },
        OBJECT_RECT,
    );
    app.chart_objects.set(vec![
        chart_object(1, Geometry::HLine { price: px(mid) }, OBJECT_HLINE),
        rect,
    ]);
    for _ in 0..3 {
        pointer_frame(&ctx, &mut app, vec![]);
    }
    (ctx, app, unit)
}

#[test]
fn a_drag_with_a_tool_draws_an_object_and_does_not_pan_or_move_the_prices() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut app, unit) = drawing_scene(dir.path());
    let mid = middle_cents(&app);
    let (view, zoom) = (app.chart.viewport(), app.chart.price_zoom());
    for tool in [DrawTool::Rect, DrawTool::FilledRect, DrawTool::Trend] {
        app.chart_objects.set_tool(Some(tool));
        app.chart_objects.take_events();
        let from = object_point(&app, 25, mid + 3 * unit);
        let to = object_point(&app, 15, mid + 6 * unit);
        drag_pointer(&ctx, &mut app, from, to);
        assert_eq!(app.chart.viewport(), view, "{tool:?}: the chart did not pan");
        assert_eq!(app.chart.price_zoom(), zoom, "{tool:?}: the prices did not move");
        let events = app.chart_objects.take_events();
        assert_eq!(events.len(), 2, "{tool:?}: {events:?}");
        let ObjectEvent::Created {
            tool: made,
            symbol,
            geometry,
        } = &events[0]
        else {
            panic!("{events:?}")
        };
        assert_eq!((*made, symbol.as_str()), (tool, "600519"));
        let (a, b) = match geometry {
            Geometry::Rect { a, b } | Geometry::Trend { a, b, .. } => (a, b),
            other => panic!("{other:?}"),
        };
        assert_eq!(a.time_us, app.chart.bars[app.chart.bars.len() - 25].bar_end_us);
        assert_eq!(b.time_us, app.chart.bars[app.chart.bars.len() - 15].bar_end_us);
        assert!(a.price != b.price);
        assert_eq!(events[1], ObjectEvent::ToolDone);
        assert_eq!(app.chart_objects.tool(), None, "{tool:?}: the tool is let go of");
    }
}

#[test]
fn a_click_with_a_line_or_text_tool_draws_it_and_the_draft_stands_until_the_events_are_taken() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut app, unit) = drawing_scene(dir.path());
    let mid = middle_cents(&app);
    for (tool, kind) in [
        (DrawTool::HLine, "HLine"),
        (DrawTool::VLine, "VLine"),
        (DrawTool::Text, "Text"),
        (DrawTool::Arrow(ArrowDir::Down), "Arrow"),
    ] {
        app.chart_objects.set_tool(Some(tool));
        app.chart_objects.take_events();
        let at = object_point(&app, 20, mid + 5 * unit);
        let left = egui::PointerButton::Primary;
        pointer_frame(&ctx, &mut app, vec![pointer_to(at)]);
        pointer_frame(&ctx, &mut app, vec![pointer_button(at, left, true)]);
        pointer_frame(&ctx, &mut app, vec![pointer_button(at, left, false)]);
        assert!(
            app.chart_objects.sketch().is_some(),
            "{kind}: the draft stands in the object's place"
        );
        let events = app.chart_objects.take_events();
        assert!(
            matches!(&events[0], ObjectEvent::Created { tool: t, .. } if *t == tool),
            "{kind}: {events:?}"
        );
        assert_eq!(app.chart_objects.sketch(), None);
        assert_eq!(app.chart_objects.tool(), None);
    }
}

#[test]
fn dragging_an_object_moves_it_and_neither_pans_nor_moves_the_prices_but_empty_space_still_pans() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut app, unit) = drawing_scene(dir.path());
    let mid = middle_cents(&app);
    let (view, zoom) = (app.chart.viewport(), app.chart.price_zoom());
    // The horizontal line, dragged by its body two units up.
    let on = object_point(&app, 20, mid);
    let to = egui::pos2(on.x, on.y - 8.0);
    drag_pointer(&ctx, &mut app, on, to);
    assert_eq!((app.chart.viewport(), app.chart.price_zoom()), (view, zoom));
    let events = app.chart_objects.take_events();
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[0], ObjectEvent::Selected(Some(1)));
    let ObjectEvent::Changed { id: 1, geometry } = &events[1] else {
        panic!("{events:?}")
    };
    let Geometry::HLine { price } = geometry else {
        panic!("{geometry:?}")
    };
    assert!(
        crate::ui::chart::value(*price) > f64::from(i32::try_from(mid).unwrap()) / 100.0,
        "dragged up: {price:?}"
    );
    assert_eq!(app.chart_objects.selected(), Some(1));
    assert!(unit > 0);
    // Empty space between the objects: the chart pans with the drag.
    let empty = empty_point(&app, 100);
    drag_pointer(&ctx, &mut app, empty, empty + egui::vec2(60.0, 0.0));
    assert_ne!(app.chart.viewport(), view, "the drag over empty space panned the chart");
    assert!(app
        .chart_objects
        .take_events()
        .iter()
        .all(|e| matches!(e, ObjectEvent::Selected(None))));
}

#[test]
fn a_double_click_on_an_object_asks_for_its_properties_and_leaves_the_view_where_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut app, _) = drawing_scene(dir.path());
    let mid = middle_cents(&app);
    let now = now_us();
    let away = ChartViewport { span: 4.0, offset: 0.0 };
    app.chart.set_viewport(away, now);
    pointer_frame(&ctx, &mut app, vec![]);
    pointer_frame(&ctx, &mut app, vec![]);
    let left = egui::PointerButton::Primary;
    let click = |ctx: &egui::Context, app: &mut TradingApp, at: egui::Pos2, times: usize| {
        pointer_frame(ctx, app, vec![pointer_to(at)]);
        for _ in 0..times {
            pointer_frame(ctx, app, vec![pointer_button(at, left, true)]);
            pointer_frame(ctx, app, vec![pointer_button(at, left, false)]);
        }
    };
    let on = object_point(&app, 20, mid);
    app.chart_objects.take_events();
    click(&ctx, &mut app, on, 2);
    assert_eq!(app.chart.viewport(), away, "the double click did not reset the view");
    let events = app.chart_objects.take_events();
    assert!(events.contains(&ObjectEvent::OpenProperties { id: 1 }), "{events:?}");
    // On empty space the double click resets the view as ever.
    let empty = empty_point(&app, 15);
    pointer_wait(1.0);
    click(&ctx, &mut app, empty, 2);
    assert_eq!(
        app.chart.viewport(),
        ChartViewport::reset(f64::from(app.chart_view.days))
    );
}

#[test]
fn a_right_click_on_an_object_asks_for_its_menu_and_puts_no_price_in_the_order_form() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut app, _) = drawing_scene(dir.path());
    let mid = middle_cents(&app);
    let right = egui::PointerButton::Secondary;
    app.order_form.price.clear();
    let on = object_point(&app, 20, mid);
    app.chart_objects.take_events();
    pointer_frame(&ctx, &mut app, vec![pointer_to(on)]);
    pointer_frame(&ctx, &mut app, vec![pointer_button(on, right, true)]);
    assert!(
        app.chart_objects.claimed_secondary(),
        "held from the press, for the host to read first"
    );
    pointer_frame(&ctx, &mut app, vec![pointer_button(on, right, false)]);
    assert!(app.chart_objects.claimed_secondary());
    assert!(
        app.order_form.price.is_empty(),
        "no price in the form: {:?}",
        app.order_form.price
    );
    let events = app.chart_objects.take_events();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ObjectEvent::ContextMenu { id: 1, .. })),
        "{events:?}"
    );
    pointer_frame(&ctx, &mut app, vec![]);
    assert!(!app.chart_objects.claimed_secondary(), "let go the frame after");
    // On empty space it is the chart's right click: the price goes into the form.
    let empty = empty_point(&app, 15);
    pointer_frame(&ctx, &mut app, vec![pointer_to(empty)]);
    pointer_frame(&ctx, &mut app, vec![pointer_button(empty, right, true)]);
    assert!(!app.chart_objects.claimed_secondary());
    pointer_frame(&ctx, &mut app, vec![pointer_button(empty, right, false)]);
    assert!(
        !app.order_form.price.is_empty(),
        "the price at the pointer is in the form"
    );
    assert!(app.chart_objects.take_events().is_empty());
}

#[test]
fn with_a_tool_picked_a_right_click_puts_no_price_in_the_order_form_either() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut app, _) = drawing_scene(dir.path());
    let right = egui::PointerButton::Secondary;
    app.chart_objects.set_tool(Some(DrawTool::Rect));
    app.order_form.price.clear();
    let at = empty_point(&app, 15);
    pointer_frame(&ctx, &mut app, vec![pointer_to(at)]);
    pointer_frame(&ctx, &mut app, vec![pointer_button(at, right, true)]);
    pointer_frame(&ctx, &mut app, vec![pointer_button(at, right, false)]);
    assert!(app.order_form.price.is_empty());
    assert_eq!(app.chart_objects.tool(), Some(DrawTool::Rect), "the tool stays");
}

#[test]
fn escape_gives_up_a_gesture_and_is_left_alone_when_there_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut app, unit) = drawing_scene(dir.path());
    let mid = middle_cents(&app);
    let left = egui::PointerButton::Primary;
    let escape = |pressed| egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    // Whether Escape was still there after the chart had its frame.
    let seen = std::cell::Cell::new(false);
    let frame_with = |app: &mut TradingApp, events: Vec<egui::Event>| {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ctx| {
                app.trading_panels(ctx);
                seen.set(ctx.input(|i| i.key_pressed(egui::Key::Escape)));
            },
        );
    };
    // Drawing a rectangle: Escape ends it and the chart keeps it.
    app.chart_objects.set_tool(Some(DrawTool::Rect));
    app.chart_objects.take_events();
    let from = object_point(&app, 25, mid + 3 * unit);
    let to = object_point(&app, 15, mid + 6 * unit);
    frame_with(&mut app, vec![pointer_to(from)]);
    frame_with(&mut app, vec![pointer_button(from, left, true)]);
    frame_with(&mut app, vec![pointer_to(to)]);
    assert!(app.chart_objects.sketch().is_some());
    frame_with(&mut app, vec![escape(true)]);
    assert!(!seen.get(), "the chart used Escape up");
    assert_eq!(app.chart_objects.gesture(), &Gesture::Idle);
    assert_eq!((app.chart_objects.sketch(), app.chart_objects.tool()), (None, None));
    assert_eq!(app.chart_objects.take_events(), [ObjectEvent::ToolDone]);
    frame_with(&mut app, vec![escape(false), pointer_button(to, left, false)]);
    // An object being dragged goes back.
    let on = object_point(&app, 20, mid);
    frame_with(&mut app, vec![pointer_to(on)]);
    frame_with(&mut app, vec![pointer_button(on, left, true)]);
    frame_with(&mut app, vec![pointer_to(egui::pos2(on.x, on.y - 30.0))]);
    assert!(app.chart_objects.sketch().is_some());
    frame_with(&mut app, vec![escape(true)]);
    assert!(!seen.get());
    assert_eq!(
        (app.chart_objects.gesture(), app.chart_objects.sketch()),
        (&Gesture::Idle, None)
    );
    frame_with(&mut app, vec![escape(false), pointer_button(on, left, false)]);
    assert!(!app
        .chart_objects
        .take_events()
        .iter()
        .any(|e| matches!(e, ObjectEvent::Changed { .. })));
    // No gesture: Escape is the host's.
    frame_with(&mut app, vec![escape(true)]);
    assert!(seen.get(), "Escape is left for the host when nothing is going on");
}

#[test]
fn a_press_on_a_locked_object_is_the_charts() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut app, _) = drawing_scene(dir.path());
    let mid = middle_cents(&app);
    let view = app.chart.viewport();
    let mut locked = chart_object(1, Geometry::HLine { price: px(mid) }, OBJECT_HLINE);
    locked.selectable = false;
    app.chart_objects.set(vec![locked]);
    pointer_frame(&ctx, &mut app, vec![]);
    pointer_frame(&ctx, &mut app, vec![]);
    let on = object_point(&app, 20, mid);
    drag_pointer(&ctx, &mut app, on, on + egui::vec2(60.0, 0.0));
    assert_ne!(
        app.chart.viewport(),
        view,
        "the drag on a locked object panned the chart"
    );
    assert_eq!(app.chart_objects.gesture(), &Gesture::Idle);
    assert!(app.chart_objects.take_events().is_empty());
}

#[test]
fn a_press_picks_nothing_while_the_frame_before_was_of_another_symbol() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut app, _) = drawing_scene(dir.path());
    let mid = middle_cents(&app);
    let left = egui::PointerButton::Primary;
    let on = object_point(&app, 20, mid);
    pointer_frame(&ctx, &mut app, vec![pointer_to(on)]);
    let mut stale = app.chart_objects.take_projection().expect("the chart was drawn");
    stale.symbol = "000001".into();
    app.chart_objects.set_projection(Some(stale));
    pointer_frame(&ctx, &mut app, vec![pointer_button(on, left, true)]);
    assert_eq!(
        app.chart_objects.gesture(),
        &Gesture::Idle,
        "nothing is picked without this symbol's frame"
    );
    pointer_frame(&ctx, &mut app, vec![pointer_button(on, left, false)]);
    // The frame after had the right projection again.
    pointer_frame(&ctx, &mut app, vec![pointer_button(on, left, true)]);
    assert!(matches!(app.chart_objects.gesture(), Gesture::Moving { id: 1, .. }));
    pointer_frame(&ctx, &mut app, vec![pointer_button(on, left, false)]);
}
