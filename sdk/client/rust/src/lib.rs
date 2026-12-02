//! kunlun client SDK.
//!
//! Connects to the kunlun gateway over TLS, logs in with an account and password, sends
//! orders, cancels, replaces and queries, and delivers everything the server sends as typed
//! [`Event`]s. The SDK also does the work the protocol leaves to clients:
//!
//! - **Heartbeats**: sent when the line is quiet (every 15 seconds by default); no
//!   downstream traffic for twice the interval counts as a disconnect.
//! - **Reconnect**: on by default, with exponential backoff and jitter well below the
//!   gateway's ban thresholds; non-retryable login rejections stop it.
//! - **Backup ports**: [`ConnectOptions::backup_ports`] (none by default) names ports of the
//!   gateway beside its address, on the same host. Every dial, the first login's included, tries
//!   the address and then each backup port in order while they cannot be connected to (refused,
//!   unreachable, timed out, closed during the TLS handshake); a certificate failure or an
//!   unresolvable host stops it at once, and a login answered or cut off is never retried on
//!   another port. A reconnect starts from the address last logged in to
//!   ([`Client::connected_addr`]). Configuration layers read their setting with
//!   [`parse_backup_ports`] ([`DEFAULT_BACKUP_PORTS`] when unset, none for `none`); see
//!   [`TlsDialer`].
//! - **Backfill**: after a reconnect, reports missed while disconnected are fetched with
//!   `Query{RepliesSinceSeq}` and delivered with [`ExecSource::Backfill`], followed by
//!   [`Event::BackfillDone`].
//! - **Dedup**: reports are identified by FIX `(49, 56, 34)` plus trading day; duplicates are
//!   dropped or flagged ([`DedupMode`]).
//! - **Query assembly**: multi-part query answers are joined by request ID, including positions
//!   ([`QueryKind::Positions`]), account PnL ([`QueryKind::AccountPnl`]), order PnL
//!   ([`QueryKind::OrderPnls`]), targets ([`QueryKind::Targets`]) and cash
//!   ([`QueryKind::AccountCash`]) with exact fixed-point amounts ([`Amount`]), the risk plan
//!   ([`QueryKind::RiskPlan`]) and the tasks ([`QueryKind::Tasks`]).
//! - **Max drawdown and recovery factor**: [`QueryKind::PositionsDrawdown`] and
//!   [`QueryKind::AccountPnlDrawdown`] carry the drawdown windows of the positions and of the
//!   account ([`QueryResult::drawdowns`], [`QueryResult::pnl_drawdowns`]) as the server counted
//!   them, today's low or high so far included; the functions of [`common::position::drawdown`]
//!   read them at a P&L to date of the moment and give the figures to show (see
//!   [Max drawdown](#max-drawdown) below).
//! - **Correlation**: every new order, cancel, replace, query, and target change gets a non-zero
//!   `client_ref` (the request ID of a query or target change) from one per-client counter; the
//!   server echoes it in the [`OrderStatus`], query answer, or [`Reject`] that answers the request. ClOrdIDs (FIX tag 11) are always
//!   assigned by the server, and cancels and replaces name the original order by `order_id`.
//! - **Market data**: [`Client::subscribe_market`], [`Client::unsubscribe_market`],
//!   [`Client::unsubscribe_market_all`], and [`Client::replace_market_subscriptions`] change the
//!   desired set of A-share symbols; values arrive as [`Event::MarketData`] (the latest bar),
//!   notices as [`Event::MarketNotice`], and every request is answered by one
//!   [`Event::SubscribeResult`]. Subscriptions belong to the connection, so the SDK sends the
//!   whole desired set again after every login, a reconnect included.
//! - **Bar pages**: [`Client::bars`] asks for one page of 5-minute bars of a range,
//!   [`Client::bars_all`] reads a whole range page by page (client-driven cursor, a page limit,
//!   cancellation); every way of not getting bars is a [`BarsResult`]. Times on the wire are UTC
//!   microseconds; [`market_local_to_utc`], [`utc_to_market_local`], [`parse_market_time`] and
//!   [`format_market_time`] convert from and to the market's time (Shanghai for A-shares).
//! - **Instrument master**: [`Client::instruments_all`] reads the daily A-share instrument master
//!   (商品档: names, boards, flags, base prices, price limits) of a day into an [`InstrumentSet`],
//!   held to one revision (a new revision meanwhile starts the reading again once);
//!   [`Client::instruments_head`] and [`today_status`] tell whether today's master is ready,
//!   [`instruments_notice`] recognises the notice of a new version, and [`InstrumentSet::label`]
//!   gives the text `名称 (代码)` (see [`instruments`]).
//! - **Targets**: [`Client::set_target`] sets or clears the trading target of a symbol, kept by
//!   the position service (see [Targets](#targets) below).
//! - **Risk plan**: [`Client::risk_plan`] reads what the account may still trade today (the day's
//!   trading limit per currency and the inventory levels per symbol), [`risk_changed`] recognises
//!   the notification that it changed, and [`RiskRefusal`] reads why the risk engine refused an
//!   order (see [Risk plan](#risk-plan) below).
//! - **Tasks**: [`Client::tasks`] reads the tasks a manager gave the account (goals in one symbol
//!   by a deadline, judged every day), and [`task_changed`] recognises the notification that they
//!   changed (see [Tasks](#tasks) below).
//! - **System announcements**: [`announcement`] reads a system announcement (notification kind 8:
//!   maintenance notices and other texts of kunlun-system, with their code, severity, window and
//!   texts in both languages) and its end; see [`announce`].
//! - **Rejects end requests**: a [`Reject`] answering a pending query or target change completes
//!   it with the reject code as its status at once, instead of letting it run into the request
//!   timeout (a bar request ends with `unavailable` and the reject code).
//! - **Forward compatibility**: a downstream frame the SDK cannot decode becomes
//!   [`Event::UndecodableFrame`] and the connection stays open.
//! - **Off-hours queue**: outside trading hours the account service may hold a day limit order
//!   and send it shortly before the next session; [`QueuedInfo`] and [`QueueStatus`] read when it
//!   is sent and how it ended from its [`OrderStatus`], and [`QueueRefusal`] the requests the
//!   queue refused ([`queue`]).
//! - **Localisation**: [`Describe`] gives English and Simplified Chinese descriptions of reject
//!   codes, enum values, connection states and errors. Everything on the wire stays English.
//!
//! Protocol types, the FIX dialect, the error catalog and market rules come from
//! `kunlun-common`, re-exported as [`common`]; the most used types are re-exported at the top
//! level, so depending on this crate alone is enough.
//!
//! # Example
//!
//! ```no_run
//! use kunlun_client::{ Client, Event, Market, NewOrderRequest, Price, Side, TrustAnchor };
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let (client, mut events) = Client::builder("gw.example.com:8888")
//!     .trust(TrustAnchor::CaPemFile("ca.pem".into()))
//!     .account("A0010000001".parse()?)
//!     .password("secret")
//!     .connect()
//!     .await?;
//!
//! let price = Price::new(108_345, 5).expect("valid scale");
//! let client_ref = client.new_order(NewOrderRequest::limit(Market::Fx, "EURUSD", Side::Buy, price, 100_000))?;
//! println!("queued, client_ref={client_ref}");
//!
//! while let Some(ev) = events.recv().await {
//!     match ev {
//!         // The answer to the request: the server-assigned ClOrdID and the order ID.
//!         Event::OrderStatus(s) if s.client_ref == client_ref => {
//!             println!("{:?} order_id={} ClOrdID={}", s.ord_status, s.order_id, s.client_order_id)
//!         }
//!         Event::Exec(e) => println!("report reply_seq={} duplicate={}", e.reply_seq, e.duplicate),
//!         Event::Closed { .. } => break,
//!         other => println!("{other:?}"),
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Targets
//!
//! The position service keeps at most one trading target per symbol of the account: a side and
//! an amount to trade on one trading day (the current one before the market's close, the next
//! trading day after it), measured against that day's buy and sell totals. A target ends at the
//! day rollover. Targets exist for A-shares only; amounts travel in minor units (fen).
//!
//! - **Reading**: [`QueryKind::Targets`] (kind 8) fills [`QueryResult::targets`] with one
//!   [`TargetSnapshot`] per symbol with a position or an active target: the target day, side and
//!   amount, the version `rev`, who changed it last and when, and the day's buy and sell totals
//!   (`legs_day` is 0 and the totals are 0 while the target day has not begun).
//!   [`QueryKind::AccountCash`] (kind 9) fills [`QueryResult::cash`] with one [`CashSnapshot`]
//!   per currency. A server that does not serve targets answers kind 8 with status `4004`.
//!   [`QueryKind::PositionsIntraday`] (kind 5, argument 1) fills [`QueryResult::positions`] and,
//!   one per position in the same order, [`QueryResult::intraday`]: the day's fills of the position
//!   matched against each other first in, first out ([`IntradayFigures`]); a server that predates
//!   it answers like [`QueryKind::Positions`] and leaves `intraday` empty.
//!   [`QueryKind::PositionsCosts`] (kind 5, argument 2) fills the same two lists and, again one per
//!   position, [`QueryResult::rounds`]: the round of the position (the position since it last left
//!   zero) with the liquidation cost of its closes and the last round that ended on the day
//!   ([`RoundCosts`]); a server that predates it answers like [`QueryKind::Positions`] and leaves
//!   `intraday` and `rounds` empty.
//! - **Writing**: [`Client::set_target`] (or [`Client::submit_target`], answered as
//!   [`Event::QueryResult`]) sends a [`TargetRequest`] that sets ([`TargetAction::Set`]) or clears
//!   ([`TargetAction::Clear`]) one symbol's target. The answer is a [`QueryResult`] of kind
//!   `Targets` with the symbol's row after the change. A target change counts against the
//!   account's order rate limit (`6001` when exceeded).
//! - **Versions**: every set, clear, and expiry raises the symbol's `rev`. A change names the
//!   version it is based on in `base_rev`: the `rev` of the symbol's row as last read, 0 for a
//!   symbol without a row. When `base_rev` is no longer current the change is refused with status
//!   `5013` (`target_conflict`) and the answer carries the current row: show it and decide again.
//!   Sending the same change with the same `base_rev` again (a resend) is answered with status 0
//!   and the row, without changing anything twice.
//! - **Refusals**: `5014` (`target_rejected`) when the market, the amount, or the number of
//!   targets is beyond the server's limits; `4004` when targets are not served; `6000`, `6001`,
//!   `6003` while the position service is busy or unavailable.
//!
//! ```no_run
//! use kunlun_client::{ Client, Market, QueryKind, Side, TargetRequest };
//!
//! # async fn run(client: Client) -> Result<(), Box<dyn std::error::Error>> {
//! let rows = client.query(QueryKind::Targets).await?;
//! let base_rev = rows.targets.iter().find(|t| t.symbol == "600519").map_or(0, |t| t.rev);
//! // Buy 600519 for 3,000,000.00 CNY today (amount in fen).
//! let req = TargetRequest::set(Market::CnA, "600519", Side::Buy, 300_000_000, base_rev).with_note("first leg");
//! let answer = client.set_target(req).await?;
//! match answer.targets.first() {
//!     Some(t) if answer.is_ok() => println!("target day {} rev {}", t.trading_day, t.rev),
//!     Some(t) => println!("changed elsewhere (status {}); now rev {}", answer.status, t.rev),
//!     None => println!("refused with status {}", answer.status),
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Max drawdown
//!
//! The position service keeps, for every position, the drawdown window of its round (the position
//! since it last left zero) and, for the account, the window of its P&L to date since its first
//! close, per market and currency. Both measure the P&L to date `S = cum_realized + unrealized`,
//! at the close of every trading day and when a round ends; the max drawdown also takes, before
//! each close, the position at the day's low when long and at its high when short (the account:
//! the sum of its positions there), today's range so far included in the answers. The answers
//! carry the windows without the point of the moment, which a client adds with its own `S` (the
//! same functions as the server's, so at the same price both show the same figures).
//!
//! - **Reading**: [`QueryKind::PositionsDrawdown`] (kind 5, argument 3) fills the lists of
//!   [`QueryKind::PositionsCosts`] and, one per position, [`QueryResult::drawdowns`]
//!   ([`DrawdownTrack`]: the running round's window and the round that ended on the trading day).
//!   [`QueryKind::AccountPnlDrawdown`] (kind 6, argument 1) fills [`QueryResult::pnl`] and, one
//!   per row, [`QueryResult::pnl_drawdowns`] (the account's [`DrawdownWindow`]; `None` before its
//!   first close). A server that predates them answers like argument 0 and leaves both lists
//!   empty ([`QueryResult::drawdown`] and [`QueryResult::pnl_drawdown`] give `None`).
//! - **Showing**: read the window at the P&L to date of the moment ([`DrawdownTrack::at`],
//!   [`DrawdownWindow::at`]), then [`DrawdownNow::shown`] with the account's deposits in the row's
//!   currency ([`CashSnapshot::transfers`] of [`QueryKind::AccountCash`]; `None` for a row of
//!   another currency): the max drawdown in basis points ([`DrawdownShown::mdd_bp`], `None`
//!   without deposits above zero) and the recovery factor in hundredths, 0 when the max drawdown
//!   rounds to 0 basis points; [`bp_pct_text`] and [`centi_text`] give the texts. A held position
//!   without a window is not measured yet; a flat one has no running round, and the round that
//!   ended on the day is [`DrawdownTrack::ended`] (shown with [`DrawdownShown::of`]).
//!
//! ```no_run
//! use kunlun_client::{ bp_pct_text, centi_text, Ccy, Client, QueryKind };
//!
//! # async fn run(client: Client) -> Result<(), Box<dyn std::error::Error>> {
//! let cash = client.query(QueryKind::AccountCash).await?;
//! let deposits = cash.cash.iter().find(|c| c.ccy == Ccy::CNY).map(|c| c.transfers);
//! let answer = client.query(QueryKind::PositionsDrawdown).await?;
//! for (i, p) in answer.positions.iter().enumerate() {
//!     // The P&L to date at the server's mark.
//!     let s_now = p.figures.cum_realized + p.figures.unrealized;
//!     let capital = if p.ccy == Ccy::CNY { deposits } else { None };
//!     match answer.drawdown(i).and_then(|t| t.at(s_now)) {
//!         Some(now) => {
//!             let shown = now.shown(capital);
//!             let pct = shown.mdd_bp.map_or_else(|| "—".to_string(), bp_pct_text);
//!             println!("{} max drawdown {pct} recovery factor {}", p.symbol, centi_text(shown.recovery_centi));
//!         }
//!         None => println!("{} has no running round, or is not measured yet", p.symbol),
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Risk plan
//!
//! The account service checks every new order against the account's risk settings of the risk
//! day: a trading limit per currency, shared by the markets whose orders use that currency, and
//! the lowest and highest position allowed per symbol (the inventory levels). A manager sets them
//! in the manager-app, and they stay in force from day to day until changed or reset; every risk
//! day starts from the day's baseline (the cash and positions at its start). A level given as 0
//! sets none on its side ([`RiskPlanSymbol::lower_bounded`], [`RiskPlanSymbol::upper_bounded`]).
//!
//! - **Reading**: [`QueryKind::RiskPlan`] (kind 10, [`Client::risk_plan`]) fills
//!   [`QueryResult::risk_plan`] with a [`RiskPlan`]: the [`RiskPlanHeader`] (risk day, whether
//!   its baseline is in place, settings version), one [`RiskPlanMarket`] per market the server's
//!   configuration lists (mode, whether its orders are accepted now; [`RiskPlan::market`], `None`
//!   for a market not listed, which is off), one [`RiskPlanPool`] per currency (baseline,
//!   adjustments, limit as given and as an amount, used, remaining, the tracked markets that use
//!   it) and one [`RiskPlanSymbol`] per symbol of a tracked market (mode, baseline position,
//!   levels as given and as quantities, position now, working buys and sells, what the market
//!   lets the account sell). An answer without market items leaves [`RiskPlan::markets`] empty.
//!   [`RiskPlanSymbol::buyable`] and [`RiskPlanSymbol::can_sell`] say how much more the account
//!   may buy or sell. A server that does not serve risk control answers with status `4004`.
//! - **Changes**: after a manager changed the settings or a new risk day started, every session
//!   of the account gets notification kind 6 ([`RISK_CHANGED_KIND`]); [`is_risk_changed`] and
//!   [`risk_changed`] recognise it, and a client reads the plan again. It is a signal, not
//!   something to show.
//! - **Refusals**: an order beyond the plan ends with reject code 5015 (day limit), 5016 (above
//!   the upper level), 5017 (below the lower level), 5018 (not sellable) or 5019 (a market order
//!   the market's rules do not take); 6000 while the risk engine waits for the day's baseline.
//!   [`RiskRefusal::parse`] reads the figures from the English text and
//!   [`RiskRefusal::describe`] gives the sentence to show, such as
//!   `超过库存上限（600519）：上限 3,000 股，目前 2,300 股，在途买入 300 股，本单 800 股`.
//!
//! ```no_run
//! use kunlun_client::{ Client, Lang, Market, RiskRefusal };
//!
//! # async fn run(client: Client) -> Result<(), Box<dyn std::error::Error>> {
//! let answer = client.risk_plan().await?;
//! match &answer.risk_plan {
//!     Some(plan) => {
//!         for pool in &plan.pools {
//!             println!("{} limit {} used {} remaining {}", pool.ccy, pool.limit, pool.used, pool.remaining);
//!         }
//!         if let Some(s) = plan.symbol(Market::CnA, "600519") {
//!             println!("600519 may buy {} and sell {}", s.buyable(), s.can_sell());
//!         }
//!     }
//!     None => println!("no risk plan (status {})", answer.status),
//! }
//! if let Some(r) = RiskRefusal::parse(5016, "risk: above_upper market=cna symbol=600519 qty=2300 working=300 order=800 upper=3000") {
//!     println!("{}", r.describe(Lang::ZhCn));
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Tasks
//!
//! A manager gives the accounts of a fund tasks (任务) in the manager-app: one symbol, one to three
//! goals (a quantity, a market value, an average cost, each at least or at most a value) and a
//! deadline. kunlun-system judges every assignment each day at 08:00 (Asia/Shanghai) on the
//! position at the previous close: every goal met is `achieved`, not met after the deadline
//! `missed`; both are final until the manager changes the goals or the deadline. The account only
//! reads its tasks.
//!
//! - **Reading**: [`QueryKind::Tasks`] (kind 11, [`Client::tasks`]) fills [`QueryResult::tasks`]
//!   with a boxed [`Tasks`]: the [`TasksHeader`] (generation and publication time of the `trading` view
//!   they come from, the newest evaluation day) and one [`TaskEntry`] per task of the account (the
//!   current revision's goals and deadline, what that revision changed, the goals before it when
//!   it was substantive, the assignment's [`TaskStatus`], the newest judgement [`TaskEval`]). How
//!   the goals stand now is [`TaskEntry::live_checks`] with [`Holding::live`]. A server that does
//!   not serve tasks answers with status `4004` ([`tasks_not_available`]): tasks are not
//!   available, which is not the same as no tasks.
//! - **Changes**: when the account's tasks changed (a task added, changed, judged or gone), every
//!   session of the account gets notification kind 7 ([`TASK_CHANGED_KIND`]); [`is_task_changed`]
//!   and [`task_changed`] recognise it, and a client reads the tasks again. It is a signal, not
//!   something to show.
//!
//! ```no_run
//! use kunlun_client::{ task_changed, tasks_cover_change, tasks_not_available, Client, Describe, Event, Lang };
//!
//! # async fn run(client: Client, ev: Event) -> Result<(), Box<dyn std::error::Error>> {
//! let answer = client.tasks().await?;
//! match &answer.tasks {
//!     Some(tasks) => {
//!         for t in &tasks.entries {
//!             println!("{} {} {} deadline {}", t.task_id, t.symbol, t.status.describe(Lang::ZhCn), t.deadline);
//!         }
//!     }
//!     None if tasks_not_available(&answer) => println!("tasks are not available"),
//!     None => println!("no answer (status {})", answer.status),
//! }
//! if let Event::Notification(n) = ev {
//!     if let Some(changed) = task_changed(&n) {
//!         let again = client.tasks().await?;
//!         let current = again.tasks.as_ref().is_some_and(|t| tasks_cover_change(t, &changed));
//!         println!("tasks {:?} changed; read again, current={current}", changed.ids);
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Features
//!
//! | feature | contents |
//! |---|---|
//! | `blocking` | [`BlockingClient`]: synchronous facade with its own runtime thread, events on a `std::sync::mpsc::Receiver`, optional waker |
//! | `update` | `update`: blocking client of the trading-App update protocol (check for a newer version, fetch its manifest, download its files with resume and size limits), through the gateway or directly to kunlun-system |

#![warn(missing_docs)]

pub use kunlun_common as common;

pub mod announce;
pub mod bars;
mod client;
mod config;
mod dedup;
mod error;
mod event;
pub mod fills;
pub mod i18n;
mod ids;
pub mod instruments;
mod query;
pub mod queue;
pub mod risk;
mod session;
mod supervisor;
pub mod task;
mod tls;

#[cfg(feature = "blocking")]
mod blocking;

#[cfg(feature = "update")]
pub mod update;

#[cfg(test)]
mod tests;

pub use announce::{
    announcement, is_announcement, Announcement, AnnouncementCategory, AnnouncementSeverity, AnnouncementState,
    AnnouncementTexts, AnnouncementWire, ANNOUNCEMENT_KIND,
};
pub use bars::{
    format_market_time, market_local_to_utc, parse_market_time, utc_to_market_local, BarsCollection, BarsEnd, BarsPage,
    BarsRequest, DEFAULT_MAX_BAR_PAGES,
};
pub use client::{Client, Events, NewOrderRequest, TargetAction, TargetRequest};
pub use config::{
    check_backup_ports, parse_backup_ports, ClientBuilder, ConnectOptions, DedupMode, ReconnectPolicy, TrustAnchor,
    DEFAULT_BACKUP_PORTS, DEFAULT_CONNECT_TIMEOUT, DEFAULT_DEDUP_KEEP_DAYS, DEFAULT_HEARTBEAT_INTERVAL,
    DEFAULT_LOGIN_TIMEOUT, DEFAULT_REQUEST_TIMEOUT, DEFAULT_TCP_CONNECT_TIMEOUT, MAX_BACKUP_PORTS,
};
pub use error::ClientError;
pub use event::{ConnState, DisconnectReason, Event, ExecEvent, ExecSource};
pub use fills::{FillHistory, FillsEnd, FillsPage, FillsRequest, DEFAULT_MAX_FILL_PAGES};
pub use i18n::{Describe, Lang};
pub use instruments::{
    instruments_notice, is_instruments_updated, shanghai_day_number, today_status, InstrumentSet, InstrumentsEnd,
    InstrumentsPage, InstrumentsRequest, TodayStatus, DEFAULT_MAX_INSTRUMENT_PAGES,
};
pub use query::QueryResult;
pub use queue::{QueueRefusal, QueueStatus, QueuedInfo};
pub use risk::{is_risk_changed, risk_changed, RiskRefusal, RiskRefusalKind, RISK_CHANGED_KIND};
pub use task::{is_task_changed, task_changed, tasks_cover_change, tasks_not_available, TASK_CHANGED_KIND};
pub use tls::{DialTimeouts, Dialed, TargetInfo, TlsDialer};

#[cfg(feature = "blocking")]
pub use blocking::{BlockingClient, EventWaker};

pub use chrono::NaiveDateTime;
pub use kunlun_common::account_id::FullAccount;
pub use kunlun_common::data_query::fills::FillsResult;
pub use kunlun_common::data_query::instrument::InstrumentsResult;
pub use kunlun_common::data_query::BarsResult;
pub use kunlun_common::engine::{CancelReject, ExecReport};
pub use kunlun_common::error::RejectCode;
pub use kunlun_common::fix_protocol::dialect::{DecodedReport, ValidatedReport};
pub use kunlun_common::instrument::wire::InstrumentItem;
pub use kunlun_common::instrument::{
    instrument_label, Board, DayStatus, Flags, InstrumentExchange, InstrumentPhase, InstrumentStatus, InstrumentsHead,
    LimitSource,
};
pub use kunlun_common::market::{classify_symbol, Market, Price};
pub use kunlun_common::order_types::{ExecType, OrdStatus, OrdType, Side, TimeInForce};
pub use kunlun_common::position::{
    bp_pct_text, centi_text, mdd_bp, recovery_centi, shown_recovery_centi, Amount, CashSnapshot, Ccy, DrawdownEnded,
    DrawdownNow, DrawdownShown, DrawdownTrack, DrawdownWindow, IntradayFigures, MarkKind, OrderPnlSnapshot, PnlAmounts,
    PnlDrawdown, PnlSnapshot, PositionCosts, PositionDrawdown, PositionIntraday, PositionSnapshot, RoundCosts,
    TargetSnapshot, TargetSource, TradeClass,
};
pub use kunlun_common::risk::{
    BoundMode, LevelBound, LimitInput, LimitMode, QtyUnit, RiskChanged, RiskDay, RiskMode, RiskPlan, RiskPlanHeader,
    RiskPlanItem, RiskPlanMarket, RiskPlanPool, RiskPlanSymbol, SettingSource,
};
pub use kunlun_common::task::{
    EvalBasis, Goal, GoalCheck, GoalChecks, GoalCmp, GoalKind, Holding, PrevGoals, TaskChanged, TaskDay, TaskEntry,
    TaskEval, TaskField, TaskGoals, TaskStatus, Tasks, TasksHeader, TasksItem,
};
pub use kunlun_common::wire::client::BarItem;
pub use kunlun_common::wire::client::{
    FillItem, LoginResponse, Notification, NotificationKind, OrderSnapshot, OrderStatus, QueryKind, Reject,
    ReplyRecord, MAX_TARGET_NOTE_LEN,
};
pub use kunlun_common::wire::client::{
    MarketData, MarketItem, MarketNotice, MarketNoticeKind, MarketRejectReason, MarketState, RejectedItem,
    SubscribeResponse, MAX_MARKET_ITEMS,
};
pub use kunlun_common::wire::{ReplaceChange, WireError};
