//! Application state, event dispatch, and the window layout.
//!
//! Each frame first takes a finished login, a finished bar load and a finished reading of the
//! instrument master, then drains every queued
//! SDK event into the models (orders, reports, notifications, the live price, the chart), then
//! draws, and last compares the new order form's symbol with the market-data subscription
//! ([`TradingApp::sync_market`]). User actions call the session's non-blocking send methods.
//! The window is repainted when an event arrives (the SDK calls the waker), when a bar load or a
//! reading of the instrument master finishes, when the next reading is due, on user input, once
//! when a "cancel sent" mark expires, when a changed symbol has
//! settled, when the chart's next load is due (every second
//! while one is waiting, for its countdown), when a query of the positions tab is due or times
//! out, when a latest price of a position turns stale, when an order sent from here stops
//! counting as working, when a target change times out, and on every second of the status bar
//! clock.
//!
//! The order form's A-share symbol (listed in the instrument master once one is held) is
//! subscribed once it has stayed unchanged for 400 ms; the old one is unsubscribed then unless a
//! position keeps it. A form cleared or holding a code in part keeps the last symbol and its chart
//! ([`crate::model::market`]). The chart follows the same symbol:
//! it loads the 5-minute bars of the last trading days when the symbol changes and after a
//! reconnect, and pushed values update its last bar. What it shows comes from the settings
//! ([`ChartView`]): the number of
//! trading days viewed at first and after a double click (`KUNLUN_GUI_CHART_DAYS`), the room kept
//! right of the newest bar (`KUNLUN_GUI_CHART_PAD_BARS`), the warm-up
//! days the volume average needs, the volume profile and the volume tone with their parameters.
//! The chart's header switches the profile on and off, which changes the drawing only, and
//! "stick right", which moves a viewport left away from the newest bar back to it after 3 s
//! (`KUNLUN_GUI_CHART_STICK_RIGHT` sets it at start); panning,
//! zooming and the header's number of days move the chart's viewport, and a viewport that
//! reaches beyond the loaded days loads more once it stayed unchanged for 400 ms. The tone is
//! drawn unless the settings switch it off. Nothing of it is written back. The chart draws the
//! open orders of its symbol from the order list ([`crate::model::order_lines`]), the average
//! cost of the position held in it from the positions (EC), the average cost once its open
//! orders filled (ECT) and that of the day's fills (1dEC, kept from the positions answers until
//! 08:00 Shanghai time of the next day, [`crate::model::cost_line`]), and every fill in it as an
//! arrow at its price, from the execution reports, once after the login from the day's reports
//! the account service keeps (`Query RepliesSinceSeq(0)`, again after a reconnect while that
//! reading has not been answered), and from the server's fill history as far back as the chart has
//! bars (`0x24 FillsRequest`, one reading at a time on its own thread, [`TradingApp::sync_fills`];
//! [`crate::model::fill_marks`]). The view and the
//! viewport's span stay when the symbol changes and after a logout. A load that did not succeed,
//! or brought fewer days than asked for while the bar store may still be filling them, is tried
//! again after 1 s, then 1.3 times as long after each further try, at most every
//! `KUNLUN_GUI_BARS_RETRY_S` seconds, and a pushed value that shows missing
//! bars loads the window again ([`TradingApp::sync_chart`], [`crate::model::chart`]). The SDK subscribes again by itself after a reconnect; logging out
//! closes the connection, which ends the subscription at the gateway, and clears the price and
//! the chart, a pending retry included.
//!
//! Statuses of orders the account service holds in its off-hours queue are listed as
//! notifications when the order list cannot tell them (expired in the queue, rejected when it was
//! sent); being queued, cancelled in the queue and amended in the queue are none, the order list
//! shows the order with when it is sent, its cancelled status or its new price and quantity. A
//! cancel or an amendment done in the queue answers the request sent from here. An
//! order the order list asks for ([`crate::model::orders::OrderBook::take_order_queries`]) is
//! queried with `Query Order` and its answer merged like the day's snapshot.
//!
//! A-share quantities are shown and typed in lots (1 lot = 100 shares) and sent in shares; the
//! system log names A-share quantities in both (`qty=150 lots=1.5`).
//!
//! The replace form sends a replace for an FX order; an A-share order, which its market cannot
//! replace, is cancelled and sent again with the change once the cancel is confirmed
//! ([`crate::model::amend`], [`TradingApp::start_amend`], [`TradingApp::sync_amend`]); the new
//! order's ClOrdID then takes the old one's place in the replace and cancel forms.
//!
//! While logged in and no text field takes the keyboard, `L` picks buy and `S` sell in the new order
//! form ([`TradingApp::take_side_keys`]).
//!
//! The chart's loads read through the bar cache ([`crate::model::bar_cache`]): the bars of closed
//! days kept from earlier loads of the symbol are taken as they are and only the other days are
//! read, a load whose days are all kept reads nothing ([`TradingApp::start_chart_load`]); what a load
//! the chart took as a success brought is kept. The cache outlives a logout for the next login to
//! the same server, whatever its account ([`TradingApp::cache_server`]).
//!
//! The positions tab ([`crate::ui::positions`]) shows the account's positions and cash, and the
//! plan tab ([`crate::ui::plan`]) the symbols' targets, from the position service, and the
//! account's risk plan, from the account service; positions, targets, cash, the account's PnL with
//! its drawdown and the risk plan are asked for together ([`RefreshSchedule`],
//! [`TradingApp::sync_positions`]): at the login (also after a reconnect), 1.5 s and 5 s after a
//! fill, every 60 s, and at 00:06 Shanghai time once the date changed; the tabs have no button for
//! it. The risk plan is also asked for at once when the account service says it changed
//! (notification kind 6, which is not listed as a notification) and when risk control refused an
//! order (5015–5019), and, while the plan answered is not of today's risk day with its baseline,
//! from 08:01 every 30 s until it is. A query in flight is not
//! sent again; one unanswered for 15 s is dropped, the tabs say so, and it goes out again at the
//! next occasion, as does one answered with a failure. Each answer replaces its data as a whole and
//! a failed one keeps the last ([`PositionsState`]). The 60-s refresh also asks for the day's
//! orders, unless a `Query Orders` sent less than 15 s before is still unanswered
//! ([`TradingApp::refresh_orders_if_idle`]), so that orders other terminals left in the
//! off-hours queue reach the order list.
//!
//! The order form, the target dialog and the positions share the connection's market-data
//! subscriptions ([`MarketSubs`]): the form's symbol, the symbol of the open target dialog
//! ([`TradingApp::sync_dialog_market`]) and the A-share symbols held or with a target, at most 20,
//! each change sent as one unsubscribe followed by one subscribe. Switching the form's symbol
//! leaves a position's symbol subscribed, and a form symbol a position already subscribed is
//! asked for again, which brings its current value at once. Closing the target dialog
//! releases its symbol unless the form or a position keeps it. A symbol the gateway
//! refuses because the connection holds its maximum is unsubscribed and shows the server's
//! price. Every value of an A-share symbol, whichever subscription brought it, is the latest
//! price the tab computes live PnL with ([`LivePrices`]); the latest prices are cleared when the
//! Shanghai date changes.
//!
//! The row buttons of both tabs open the target dialog of a symbol ([`crate::ui::target_dialog`])
//! and its open and close order windows ([`crate::ui::trade_ticket`]), one dialog and one order
//! window at a time; the plan tab's `＋目标` opens the dialog of a new target, whose code field
//! starts with the order form's A-share symbol ([`TradingApp::open_new_target_dialog`]). Opening
//! either asks for the day's orders again, unless a `Query Orders` sent
//! less than 15 s before is unanswered, so that the working orders they count include those other
//! terminals left in the off-hours queue. The order windows also check an order against the risk
//! plan of today, warning only. A target change ([`TradingApp::send_target_change`])
//! waits at most 15 s for its answer; the row an answer carries becomes the symbol's row on the
//! tabs, also after the dialog was closed. A `Reject` of a target change carries no request ID and
//! ends the change the dialog waits for. Confirming an order window sends its order like the new
//! order form and closes the window ([`TradingApp::confirm_ticket`]). The order window's cash check
//! reads the cash only while the last cash query brought data.
//!
//! The left panel carries two tabs while logged in ([`SideTab`]): `交易` with the new order, replace
//! and cancel forms, and `任务` with the account's tasks ([`crate::ui::tasks`]). A right click on the
//! chart (a price into the new order form, or with a double click into the replace form), a ClOrdID
//! clicked in the order list (or its `改`) and the side keys open `交易`. A symbol clicked in a table
//! and a task's name fill the form while `任务` is open as well, but leave the tab open and
//! put a dot on `交易` instead ([`TradingApp::note_form_written`]); opening `交易` takes the dot away.
//! The
//! tasks are asked for with the positions ([`RefreshSchedule`]) but not after fills, and at once
//! when the account service says they changed (notification kind 7, which is not listed as a
//! notification); comparing each list with the last one adds a notification for every task newly
//! assigned and every task that reached a final status ([`crate::model::tasks`]). Their symbols
//! share the market-data subscriptions after every other symbol.
//!
//! System announcements (notification kind 8) are told apart by their key and revision
//! ([`crate::model::announcements`], [`TradingApp::on_announcement`]): a new one, a later revision
//! and the early end of one held are listed in full in the notifications tab, a repeat (the server
//! sends the announcements in effect again after every login) and the end of one not held are not.
//! Those of `warning` and above show as banners under the status bar, a lasting one while in
//! effect, an instant one until closed ([`crate::ui::announce_banner`]). While not logged in the
//! status bar says `系统维护中` as long as a
//! maintenance notice is in effect, and the login screen shows the latest one; a login and a
//! logout clear the announcements with the notifications, except that latest maintenance notice
//! and the banners closed. Nothing of it is written to disk.
//!
//! The daily A-share instrument master (商品档, [`crate::model::instruments`]) is read on a thread
//! of its own ([`crate::bridge::PendingInstruments`]) at the login and after a reconnect, at 08:10
//! Shanghai time, at once on the market notice of a new version (kind 6, which is not listed), when
//! the status bar's instrument count is clicked, and every 2 minutes from 08:10 until 15:00 while today's
//! master is not ready or a reading failed ([`TradingApp::sync_instruments`]). It is held in
//! memory; a logout keeps it for the next login to the same server, which shows its names at once
//! and reads it again as any login does. The codes and names of every complete master read are
//! also saved to `cache/instruments.json` next to the executable, on a thread of their own
//! ([`TradingApp::with_instrument_file`], [`crate::model::instrument_store`]); the first login of
//! a run and a login to another server start with them until the server's master is read, so
//! names show at once there too, without the day's prices and marks
//! ([`crate::model::instruments::InstrumentBook::from_saved`]). Where a code and its name show
//! together they read `名称 (代码)` (`贵州茅台 (600519)`) under the header `商品`: the order,
//! positions, plan and reports tables, the task cards, the notifications, the order summaries, the chart's title and the
//! titles of the target and order windows; a click still puts the code into the order form. The
//! new order form searches it by code and name and shows the symbol's name, board, flags,
//! previous close and price limits ([`crate::ui::order_form`]). A server without it answers
//! `4004`: the status bar says so, every place shows codes alone, and the `Reject` is no
//! notification.
//!
//! A login takes the account and password from the login card and everything else from the
//! connection settings ([`crate::config::ConnectionConfig`]): the server's address, its backup ports
//! and the CA certificate the server is verified with. Settings that cannot be used disable the
//! login. Every login first checks the CA certificate candidates again
//! ([`TradingApp::start_login`]), so a certificate put in place while the App runs is used by the
//! next login, and one that is missing or not usable stops the login before anything connects. A
//! login, or an update check started from the About window or a download, whose server certificate
//! cannot be verified pauses logins and update checks for [`TLS_COOLDOWN_US`], so that repeated
//! tries do not get this computer blocked by the gateway. The automatic update check at start does
//! not: the login card shows nothing about the certificate until a login fails on it.
//!
//! Layout: the status bar on top, the banners of the announcements in effect under it while there
//! are any. Logged out or logging in, the rest of the window shows only the
//! login block in its middle ([`crate::ui::login::screen`]). Logged in: the left panel's tabs on
//! the left (440 points wide at start, [`SIDE_PANEL_WIDTH`]), the tabs (orders,
//! positions, plan, funds, notifications, system) along the bottom, 250 points tall at start
//! ([`TABS_HEIGHT`]; dragging their top edge makes them taller or lower, at least
//! [`TABS_MIN_HEIGHT`] and leaving the chart [`CHART_MIN_HEIGHT`]), and the price chart in the
//! space above the tabs. The settings menu at the right end of the
//! status bar switches the language, which is saved for the next start where the settings allow
//! ([`TradingApp::set_lang`]), and opens the About window.
//!
//! The screenshot menu left of the settings button copies or saves the whole window or the price
//! chart ([`crate::ui::screenshot`]): each frame first takes the window's pixels asked for in the
//! last one, the chart notes where it was drawn, and the end of the frame asks for the pixels of a
//! pick once two more frames were drawn, so that the closed menu is not in them. Screenshots are
//! saved as PNG into `screenshots/` next to the executable ([`TradingApp::with_screenshot_dir`]).
//!
//! `导出` right of `设置` on the orders, positions, plan and funds tabs makes a sheet of the table
//! as the tab shows it, draws it on a thread of its own and copies it as a PNG or saves it as a PNG
//! or a PDF into `exports/` next to the executable ([`crate::ui::export`],
//! [`TradingApp::with_export_dir`]); each frame first takes the end of the export under way.
//!
//! The `设置` menu at the top of each tab with a table hides its columns ([`crate::ui::columns`]).
//! The columns hidden are the account's own: a login reads those its account hid from
//! `cache/columns.json` next to the executable ([`TradingApp::with_column_file`]), every change
//! writes them back there for the account's next login ([`TradingApp::save_columns`],
//! [`crate::model::column_store`]), and a logout shows every column until the next login.
//!
//! The About window checks for a newer version and downloads it ([`crate::update::Updater`]), on
//! threads of their own and over connections of their own, never the trading one. They go to the
//! gateway of the session while logged in (first to the address the session is logged in to),
//! else to the address of the connection settings verified with their CA certificate, the way a
//! login would; the other ports of the gateway (the port of its address and the backup ports) are
//! tried in turn while one cannot be connected to ([`TradingApp::update_endpoint`]). Logged out,
//! a check the button starts checks the CA certificate again first, and none starts while the
//! connection settings or the CA certificate cannot be used. Unless `KUNLUN_GUI_UPDATE_CHECK=0`,
//! one check starts with the first frame, unless the connection settings or the CA certificate
//! cannot be used, which the log notes. The settings button carries its dot while a newer version
//! is known; the window is repainted every second while a download runs, and while logins pause
//! for the countdown on their buttons.
//!
//! A downloaded version is installed from the About window or, at the next start, from a question
//! asked before the login ([`InstallFlow`], [`crate::ui::install`]): the dialog names the open
//! orders, which stay on the server, and warns during A-share trading hours. Installing hands the
//! staged version to the apply step ([`crate::update::handoff`]) and, once it reports, closes the
//! window; [`eframe::App::on_exit`] closes the trading connection. A version started by an update
//! confirms it after its first frame was drawn ([`TradingApp::with_update_start`]), and a
//! notification says what the update did, or why it was rolled back.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use kunlun_client::common::engine::CxlRejResponseTo;
use kunlun_client::common::wire::client::MsgType;
use kunlun_client::update::Endpoint;
use kunlun_client::{
    BarItem, BarsCollection, BarsEnd, ClientError, DecodedReport, Event, EventWaker, ExecEvent, ExecType, Lang, Market,
    NewOrderRequest, OrderStatus, Price, QueryKind, QueryResult, QueueStatus, RejectCode, ReplaceChange,
    RiskRefusalKind, Side, TargetAction, TrustAnchor,
};

use crate::bridge::{
    repaint_waker, LoginRequest, PendingBars, PendingFills, PendingInstruments, PendingLogin, Session,
};
use crate::config::{ports_text, AppConfig, EnvSave, PresetPassword, ACCOUNT_KEY, PASSWORD_KEY};
use crate::i18n::{texts, Texts};
use crate::logging::SharedLog;
use crate::model::amend::{amend_terms, AmendStage, AmendStep, ClientAmend};
use crate::model::announcements::{ms_of, Announcements, Change};
use crate::model::bar_cache::{combine, fetch_request, load_days, BarCache, CachePlan};
use crate::model::brand::Brand;
use crate::model::chart::{cna_today, warmup_days, ChartLoad, ChartState, LoadRequest};
use crate::model::chart_clicks::{RightClick, RightClicks};
use crate::model::chart_objects::ChartObjects;
use crate::model::column_store::{self, Saved as ColumnsSaved};
use crate::model::columns::HiddenColumns;
use crate::model::cost_line::DayCosts;
use crate::model::extra_layer::ExtraLayer;
use crate::model::fill_marks::{history_start, FillMarks, HistoryOutcome};
use crate::model::host_tab::HostTab;
use crate::model::input::{cna_price, parse_account, CancelForm, ChangeKind as ReplaceKind, OrderForm, ReplaceForm};
use crate::model::instrument_finder::InstrumentFinder;
use crate::model::instrument_store::{self, SavedMaster};
use crate::model::instruments::{InstrumentBook, InstrumentFetch, InstrumentSchedule, Next};
use crate::model::log::LogLevel;
use crate::model::lots::{format_lots, is_cna};
use crate::model::market::{followed_symbol, market_symbol, MarketWatch, Plan, SymbolSwitch};
use crate::model::notices::{code_in_fix_text, Notice, NoticeKind, Notices, UpdateNotice};
use crate::model::orders::{OrderBook, OrderFilter};
use crate::model::plan_price::{row_plan_price, PlanPrice};
use crate::model::positions::{
    cny_cash, equity, orders_requery_due, rows, shanghai_day, symbol_row, LivePrices, PositionRow, PositionsState,
    RefreshKind, RefreshSchedule,
};
use crate::model::price_step::{self, PriceSteps};
use crate::model::qty_shortcuts::{plan_lots, BaseOff};
use crate::model::reports::{ReportFilter, ReportLog};
use crate::model::risk::ticket_risk;
use crate::model::row_marks::RowMarks;
use crate::model::subscriptions::{limit_refusals, position_candidates, MarketSubs, SubsDiff};
use crate::model::target_dialog::{ChangeKind, DialogInputs, TargetDialog};
use crate::model::targets::Legs;
use crate::model::tasks::{TaskFailure, TaskNoticeKind, TaskState};
use crate::model::ticket::{sell_cap, Ticket, TicketInputs, TicketKind};
use crate::model::timefmt::now_us;
use crate::model::volume_profile::{width_share, VpParams};
use crate::model::volume_tone::ToneParams;
use crate::model::working::{both_sides, opposite, pending_expiry_in, unreported_buys, working};
use crate::ui;
use crate::update::handoff::{self, Handoff, HandoffError, HandoffState, HANDOFF_WAIT};
use crate::update::launch::{default_launcher, Launcher};
use crate::update::layout::InstallLayout;
use crate::update::startup::{self, StartReport};
use crate::update::state::UpdateRecord;
use crate::update::{Blocker, UpdateFailure, UpdateStatus, Updater};

/// How long a sent cancel keeps its button disabled without an answer.
pub const CANCEL_GRACE_US: u64 = 3_000_000;

/// How long logins and update checks pause after the server certificate could not be verified:
/// the gateway blocks an address after 5 failed handshakes within 60 s, and with this pause one
/// computer makes at most 3 logins and an update check in a minute.
pub const TLS_COOLDOWN_US: u64 = 20_000_000;

/// Connection lifecycle.
pub(crate) enum Conn {
    /// Not logged in
    Idle,
    /// First login running in the background
    Connecting(PendingLogin),
    /// Logged in, or reconnecting
    Active(Session),
}

/// Login form state: the account and password typed, whether a successful login is remembered in
/// `.env`, the outcome of the last login and the pause after a certificate failure. The password
/// lives here only until it is handed to the login thread; a password from `.env` is put back after
/// a failed login, a cancelled one, or a logout.
#[derive(Default)]
pub struct LoginForm {
    pub account: String,
    pub password: String,
    /// "Remember account and password": a successful login saves its account and password in
    /// `.env`; unticked, it clears a saved password ([`CredentialsSave`])
    pub remember: bool,
    pub error: Option<ClientError>,
    /// Until when (unix microseconds) logins and update checks pause after the server certificate
    /// could not be verified; 0 for no pause
    pub cooldown_until_us: u64,
    /// Why the log file's folder could not be opened from the card's link, until it opens
    pub log_open_failed: Option<String>,
}

/// What a login that succeeds does with the account and password saved in `.env`, decided when it
/// starts from [`LoginForm::remember`].
pub(crate) enum CredentialsSave {
    /// Save this account and password (`KUNLUN_ACCOUNT`, `KUNLUN_PASSWORD`)
    Remember { account: String, password: PresetPassword },
    /// Clear a saved password; the account stays
    Forget,
}

/// Result of the last send from a form.
pub(crate) enum Feedback {
    /// Queued and not answered yet; the label says what was sent. The first answer to the
    /// request removes it: a status or reject carrying its `client_ref`, or for a cancel or
    /// replace a report of that kind about the target `order_id`.
    Sent {
        label: fn(&Texts) -> &'static str,
        client_ref: u32,
        order_id: Option<u64>,
    },
    /// Not sent
    Failed(ClientError),
}

/// Removes a "sent" message once `answered(client_ref, order_id)` says the event answers it.
fn settle(feedback: &mut Option<Feedback>, answered: impl Fn(u32, Option<u64>) -> bool) {
    if let Some(Feedback::Sent {
        client_ref, order_id, ..
    }) = feedback
    {
        if answered(*client_ref, *order_id) {
            *feedback = None;
        }
    }
}

/// `sym=600519 day=20261102 days=5 warmup=2`: a chart load in the system log.
fn load_fields(req: &LoadRequest) -> String {
    format!(
        "sym={} day={} days={} warmup={}",
        req.symbol, req.day, req.days, req.warmup
    )
}

/// `20261112r2`, or `-` without one: the version of the instrument master held, in the system log.
fn held_text(held: Option<(u32, u32)>) -> String {
    held.map_or_else(|| "-".to_string(), |(day, rev)| format!("{day}r{rev}"))
}

/// Tabs of the central panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    Orders,
    Positions,
    Plan,
    /// The trading limits of the day per currency
    Funds,
    /// FIX reports; its entry is commented out of the tab bar, so nothing selects it
    #[allow(dead_code)]
    Reports,
    Notices,
    Log,
    /// The tab a host program adds and draws itself; in the bar only while `host_tab` is set
    Host,
}

/// Tabs of the left panel while logged in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SideTab {
    /// The new order, replace and cancel forms
    Trade,
    /// The account's tasks
    Tasks,
}

/// Installing the staged version.
pub(crate) enum InstallFlow {
    /// Nothing asked
    Idle,
    /// The dialog asks whether to install now
    Confirm {
        /// Asked at the start, before the login
        at_start: bool,
    },
    /// The apply step was started and has not reported yet
    Starting(Handoff),
    /// The apply step reported; the window is closing
    Closing,
    /// The apply step did not take over; the App goes on
    Failed(HandoffError),
}

/// What the chart shows: how many trading days it views at first, whether it keeps the plot at
/// the newest bar, whether it draws the volume profile and colours the candles by their volume
/// tone, and the parameters of both; the tone's moving average sets how many warm-up days are
/// loaded in front of the shown ones. Built from the settings; the chart's header switches the
/// profile and "stick right" and changes the profile's parameters at run time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChartView {
    /// Trading days viewed at first and after a double click on the chart
    pub days: u8,
    /// Whether a viewport moved back from the newest bar goes back to it once it stayed unmoved
    /// for [`crate::model::chart::STICK_RIGHT_US`]
    pub stick_right: bool,
    /// Bars of room the plot keeps right of the newest bar
    pub pad_bars: u8,
    /// Whether the volume profile is drawn
    pub vp_enabled: bool,
    /// The volume profile
    pub vp: VpParams,
    /// Longest volume row of a segment as a share of the segment's width
    pub vp_width: f32,
    /// Whether the candles are coloured by their volume tone
    pub tone_enabled: bool,
    /// Volume tone of the bars
    pub tone: ToneParams,
}

impl ChartView {
    /// The view the settings ask for.
    pub fn of(cfg: &AppConfig) -> Self {
        Self {
            days: cfg.chart_days,
            stick_right: cfg.chart_stick_right,
            pad_bars: cfg.chart_pad_bars,
            vp_enabled: cfg.vp_enabled,
            vp: cfg.vp,
            vp_width: width_share(cfg.vp_width_pct),
            tone_enabled: cfg.tone_enabled,
            tone: cfg.tone,
        }
    }

    /// Trading days loaded in front of the shown ones for the volume average.
    pub fn warmup(&self) -> u8 {
        warmup_days(self.tone.ma_len)
    }

    /// An empty chart viewing `span` trading days with this view's warm-up days and room right of
    /// the newest bar, whose loads that do not succeed are tried again every `retry_us`.
    pub fn chart(&self, span: f64, retry_us: u64) -> ChartState {
        ChartState::with_retry(retry_us)
            .with_view(span, self.warmup())
            .with_pad(self.pad_bars)
    }
}

/// Height of the bottom tabs at start, in points; dragging their top edge changes it
/// ([`crate::ui::tabs::resize_edge`]).
pub(crate) const TABS_HEIGHT: f32 = 250.0;

/// The bottom tabs are never drawn lower than this, in points: the tab bar and a few rows.
pub(crate) const TABS_MIN_HEIGHT: f32 = 100.0;

/// Height the chart keeps above the bottom tabs however tall they are dragged, in points.
pub(crate) const CHART_MIN_HEIGHT: f32 = 160.0;

/// Width of the left panel at start, in points: what the cards of the tasks tab take, so that
/// `交易` and `任务` open equally wide. The panel can be dragged wider or narrower (not below
/// 300 points), and content wider than it widens it.
pub(crate) const SIDE_PANEL_WIDTH: f32 = 440.0;

/// Size of the window at start, in points: wide enough for the summary of the positions and plan
/// tabs in Chinese beside the left panel at [`SIDE_PANEL_WIDTH`].
pub const WINDOW_SIZE: [f32; 2] = [1888.0, 860.0];

/// One part of a chart load read from the server.
enum FetchPart {
    /// Being read on its own thread
    Running(PendingBars),
    /// Answered
    Done(Result<BarsCollection, ClientError>),
}

/// The chart's load running: the kept bars inside its days and the parts read from the server
/// ([`crate::model::bar_cache`]). Dropping it cancels the parts still running.
pub(crate) struct ChartFetch {
    /// The chart's load
    pub req: LoadRequest,
    /// The days it covers, first and last (`YYYYMMDD`)
    days: (u32, u32),
    /// The kept bars inside them
    cached: Vec<BarItem>,
    /// The parts read
    parts: Vec<FetchPart>,
}

impl ChartFetch {
    /// Takes the answers of the parts that finished; returns the load's answer once every part has
    /// answered, or as soon as one failed (the others are cancelled then).
    fn poll(&mut self) -> Option<Result<BarsCollection, ClientError>> {
        for part in &mut self.parts {
            if let FetchPart::Running(pending) = part {
                if let Some(result) = pending.poll() {
                    *part = FetchPart::Done(result);
                }
            }
        }
        let failed = self.parts.iter().any(|p| match p {
            FetchPart::Done(Err(_)) => true,
            FetchPart::Done(Ok(c)) => matches!(c.end, BarsEnd::Failed | BarsEnd::Cancelled),
            FetchPart::Running(_) => false,
        });
        if !failed && self.parts.iter().any(|p| matches!(p, FetchPart::Running(_))) {
            return None;
        }
        let answers = std::mem::take(&mut self.parts)
            .into_iter()
            .filter_map(|p| match p {
                FetchPart::Done(r) => Some(r),
                FetchPart::Running(_) => None,
            })
            .collect();
        Some(combine(std::mem::take(&mut self.cached), answers))
    }
}

/// The whole application.
pub struct TradingApp {
    pub cfg: AppConfig,
    pub(crate) lang: Lang,
    pub(crate) log: SharedLog,
    pub(crate) log_file: Option<PathBuf>,
    pub(crate) waker: EventWaker,
    pub(crate) conn: Conn,
    pub orders: OrderBook,
    pub(crate) reports: ReportLog,
    pub notices: Notices,
    /// System announcements: the banners, the status bar's word on maintenance and the login
    /// screen's maintenance notice, in memory only
    pub(crate) announcements: Announcements,
    pub login: LoginForm,
    /// What the running login does with the saved account and password when it succeeds
    credentials_save: Option<CredentialsSave>,
    pub order_form: OrderForm,
    pub(crate) order_feedback: Option<Feedback>,
    pub(crate) replace_form: ReplaceForm,
    /// The step of the price fields' arrows, one per market
    pub(crate) price_steps: PriceSteps,
    /// The text of the step's field of the new order form and of the replace form
    pub(crate) order_step: String,
    pub(crate) replace_step: String,
    /// Where the steps are kept (`cache/price_steps.json` next to the executable, [`price_step`]);
    /// `None` keeps them until the App closes
    price_step_file: Option<PathBuf>,
    /// The instrument finder beside the new order form's symbol
    pub(crate) finder: InstrumentFinder,
    pub(crate) replace_feedback: Option<Feedback>,
    /// The A-share replace done as a cancel and a new order, running or the last one
    pub(crate) amend: Option<ClientAmend>,
    pub(crate) cancel_form: CancelForm,
    pub(crate) cancel_feedback: Option<Feedback>,
    pub(crate) tab: Tab,
    /// The open tab of the left panel
    pub(crate) side_tab: SideTab,
    /// The order forms were filled from elsewhere while the tasks tab was open; `交易` carries a
    /// dot until it is opened
    pub(crate) trade_hint: bool,
    /// The account's tasks
    pub tasks: TaskState,
    pub(crate) show_closed: bool,
    /// The orders tab's side, symbol, market and keyword filters
    pub(crate) order_filter: OrderFilter,
    pub(crate) report_filter: ReportFilter,
    pub(crate) report_page: usize,
    pub(crate) report_detail: Option<u64>,
    pub(crate) log_follow: bool,
    /// The columns the tabs hide, picked in their `设置` menus: those of the account logged in,
    /// read from [`TradingApp::column_file`] at the login; every column while logged out
    pub(crate) hidden_columns: HiddenColumns,
    /// The account the hidden columns are kept for: the one of the last login, `None` while
    /// logged out
    pub(crate) columns_account: Option<String>,
    /// The file the columns each account hides are kept in (`cache/columns.json` next to the
    /// executable, [`column_store`]); `None` keeps them until the App closes
    pub(crate) column_file: Option<PathBuf>,
    /// The file the codes, names and industries of the last instrument master read are kept in
    /// (`cache/instruments.json` next to the executable, [`instrument_store`]); `None` keeps them
    /// until the App closes
    pub(crate) instrument_file: Option<PathBuf>,
    pub orders_query: Option<u32>,
    /// When the `Query Orders` in flight was sent
    pub(crate) orders_query_sent_us: Option<u64>,
    /// Request IDs of the `Query Order` requests not answered yet
    pub(crate) order_queries: HashSet<u32>,
    /// Subscription and latest value of the order form's A-share symbol
    pub(crate) market: MarketWatch,
    /// The daily A-share instrument master, in memory only
    pub instruments: InstrumentBook,
    /// When the instrument master is read
    pub(crate) instrument_schedule: InstrumentSchedule,
    /// The reading of the instrument master running on its own thread
    pub(crate) instrument_load: Option<PendingInstruments>,
    /// Positions, targets, cash and the risk plan of the positions and plan tabs
    pub positions: PositionsState,
    /// The chart's 1dEC lines, taken from every positions answer and kept past the day's end
    pub(crate) day_costs: DayCosts,
    /// The account's A-share fills of the session, drawn on the chart as arrows
    pub(crate) fills: FillMarks,
    /// The reading of a symbol's fill history running on its own thread
    pub(crate) fills_load: Option<PendingFills>,
    /// When the positions and plan tabs ask for positions, targets, cash and the risk plan
    pub(crate) refresh: RefreshSchedule,
    /// Latest bar of every A-share symbol a value arrived for
    pub live: LivePrices,
    /// Market-data subscriptions of the order form and the positions
    pub subs: MarketSubs,
    /// When the connection last dropped (unix microseconds; 0: not since the login)
    pub last_disconnect_us: u64,
    /// Height of the bottom tabs as last dragged ([`TABS_HEIGHT`] at start); drawn within what the
    /// window leaves them ([`crate::ui::tabs::height_in`]), kept when the window is too low for it
    pub(crate) tabs_height: f32,
    /// The target dialog, while open
    pub(crate) target_dialog: Option<TargetDialog>,
    /// Request IDs of the target changes not answered yet, the dialog's or not
    pub(crate) target_changes: HashSet<u32>,
    /// The open or close order window, while open
    pub(crate) ticket: Option<Ticket>,
    /// What the chart shows
    pub chart_view: ChartView,
    /// Bars of the subscribed symbol
    pub(crate) chart: ChartState,
    /// The chart's load running: kept bars and the parts read on their own threads
    pub(crate) chart_load: Option<ChartFetch>,
    /// The bars of closed days kept from the chart's loads
    pub(crate) bar_cache: BarCache,
    /// The server (the login's address, also when the login went through a backup port) the
    /// instrument master, the latest prices and the bars of closed days come from; they outlive a
    /// logout and serve the next login to the same server, whatever its account, while a login to
    /// another server starts them empty
    pub(crate) cache_server: Option<String>,
    /// Right clicks on the chart, told apart into single and double ones
    pub(crate) right_clicks: RightClicks,
    /// Where the chart drew its plot in the last frame and the prices it showed; `None` without
    /// drawn bars
    pub(crate) chart_plot: Option<ui::chart::PlotScale>,
    /// Lines a host asks the chart to draw besides its own; empty unless a host fills it
    pub chart_extra: ExtraLayer,
    /// Lines, rectangles and texts a host asks the chart to draw and lets the player edit with the
    /// pointer; empty unless a host fills it
    pub chart_objects: ChartObjects,
    /// Marks a host asks the positions table to show; empty unless a host fills them
    pub row_marks: RowMarks,
    /// A tab a host adds in front of the tab bar's own; `None` unless a host sets it
    pub host_tab: Option<HostTab>,
    /// The logo and name a host shows on the login screen; `None` unless a host sets it
    pub brand: Option<Brand>,
    /// The screenshots of the status bar's menu: the one under way, where the chart was drawn and
    /// what became of the last
    pub(crate) screenshots: ui::screenshot::Screenshots,
    /// The exports of the tabs' tables: the one under way and what became of the last
    pub(crate) exports: ui::export::Exports,
    /// Whether the About window is open
    pub(crate) about_open: bool,
    /// Whether a newer version of the App is known to be available; the settings button and its
    /// About item then carry a dot
    pub(crate) update_available: bool,
    /// Checks for and downloads of a newer version
    pub(crate) updater: Updater,
    /// Whether the check at start (`KUNLUN_GUI_UPDATE_CHECK`) was considered
    update_started: bool,
    /// Starts the processes of an update
    pub(crate) launcher: Arc<dyn Launcher>,
    /// Installing the staged version
    pub(crate) install: InstallFlow,
    /// "Install at next start" was picked
    pub(crate) install_deferred: bool,
    /// The installation directory the start looked at, for the confirmation of an update
    update_layout: Option<InstallLayout>,
    /// The update to confirm once the first frame was drawn
    update_confirm: Option<UpdateRecord>,
    /// The removal of an update's leftovers, running in the background
    pub(crate) update_cleanup: Option<JoinHandle<()>>,
    /// Language the window title is currently in
    title_lang: Lang,
}

impl TradingApp {
    /// Builds the application; installs fonts and text sizes into the egui context.
    pub fn new(ctx: &egui::Context, cfg: AppConfig, log: SharedLog, log_file: Option<PathBuf>) -> Self {
        crate::fonts::install(ctx);
        ctx.style_mut(|s| {
            for (style, size) in [
                (egui::TextStyle::Body, 14.0),
                (egui::TextStyle::Button, 14.0),
                (egui::TextStyle::Monospace, 13.0),
                (egui::TextStyle::Small, 11.0),
                (egui::TextStyle::Heading, 18.0),
            ] {
                if let Some(f) = s.text_styles.get_mut(&style) {
                    f.size = size;
                }
            }
        });
        let login = LoginForm {
            account: cfg.account.clone(),
            password: cfg.password.as_str().to_string(),
            remember: cfg.password.is_set() && cfg.env_store.can_save(),
            ..LoginForm::default()
        };
        let launcher = default_launcher(cfg.env_file_var.clone());
        let (cfg_lang, cfg_cache) = (cfg.lang, cfg.bar_cache_symbols);
        let chart_view = ChartView::of(&cfg);
        let chart = chart_view.chart(f64::from(chart_view.days), cfg.bars_retry_s.saturating_mul(1_000_000));
        Self {
            lang: cfg.lang,
            cfg,
            log,
            log_file,
            waker: repaint_waker(ctx),
            conn: Conn::Idle,
            orders: OrderBook::default(),
            reports: ReportLog::default(),
            notices: Notices::default(),
            announcements: Announcements::default(),
            login,
            credentials_save: None,
            order_form: OrderForm::default(),
            order_feedback: None,
            replace_form: ReplaceForm::default(),
            price_steps: PriceSteps::default(),
            order_step: String::new(),
            replace_step: String::new(),
            price_step_file: None,
            finder: InstrumentFinder::default(),
            replace_feedback: None,
            amend: None,
            cancel_form: CancelForm::default(),
            cancel_feedback: None,
            tab: Tab::Orders,
            side_tab: SideTab::Trade,
            trade_hint: false,
            tasks: TaskState::default(),
            show_closed: false,
            order_filter: OrderFilter::default(),
            report_filter: ReportFilter::default(),
            report_page: 0,
            report_detail: None,
            log_follow: true,
            hidden_columns: HiddenColumns::default(),
            columns_account: None,
            column_file: None,
            instrument_file: None,
            orders_query: None,
            orders_query_sent_us: None,
            order_queries: HashSet::new(),
            market: MarketWatch::default(),
            instruments: InstrumentBook::default(),
            instrument_schedule: InstrumentSchedule::default(),
            instrument_load: None,
            positions: PositionsState::default(),
            day_costs: DayCosts::default(),
            fills: FillMarks::default(),
            fills_load: None,
            refresh: RefreshSchedule::default(),
            live: LivePrices::default(),
            subs: MarketSubs::default(),
            last_disconnect_us: 0,
            tabs_height: TABS_HEIGHT,
            target_dialog: None,
            target_changes: HashSet::new(),
            ticket: None,
            chart_plot: None,
            chart_extra: ExtraLayer::default(),
            chart_objects: ChartObjects::default(),
            row_marks: RowMarks::default(),
            host_tab: None,
            brand: None,
            chart_view,
            chart,
            chart_load: None,
            bar_cache: BarCache::new(usize::from(cfg_cache)),
            cache_server: None,
            right_clicks: RightClicks::default(),
            screenshots: ui::screenshot::Screenshots::new(None),
            exports: ui::export::Exports::new(None),
            about_open: false,
            update_available: false,
            updater: Updater::unprepared(),
            update_started: false,
            launcher,
            install: InstallFlow::Idle,
            install_deferred: false,
            update_layout: None,
            update_confirm: None,
            update_cleanup: None,
            title_lang: cfg_lang,
        }
    }

    /// The application with `updater` (the installation directory's lock and the built-in keys);
    /// without it updates are checked for but not downloaded. A version staged before this start
    /// is offered at once, before the login.
    pub fn with_updater(mut self, updater: Updater) -> Self {
        self.updater = updater;
        self.update_available = self.updater.newer_known();
        if matches!(self.updater.status(), UpdateStatus::Ready(_)) && self.updater.staged().is_some() {
            self.install = InstallFlow::Confirm { at_start: true };
        }
        self
    }

    /// The application saving screenshots in `dir` (`screenshots/` next to the executable); without
    /// it, as at the start, screenshots are copied but not saved.
    pub fn with_screenshot_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.screenshots = ui::screenshot::Screenshots::new(dir);
        self
    }

    /// The application saving the tabs' exports in `dir` (`exports/` next to the executable);
    /// without it, as at the start, exports are copied but not saved.
    pub fn with_export_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.exports = ui::export::Exports::new(dir);
        self
    }

    /// The application keeping the columns each account hides in `file` (`cache/columns.json` next
    /// to the executable, [`column_store::file_in`]); without it, as at the start, they are kept
    /// until the App closes.
    pub fn with_column_file(mut self, file: Option<PathBuf>) -> Self {
        self.column_file = file;
        self
    }

    /// The application keeping the codes and names of the instrument master in `file`
    /// (`cache/instruments.json` next to the executable, [`instrument_store::file_in`]): every
    /// complete master read is saved there, and the first login and a login to another server
    /// start with it; without it, as at the start, they start with no master.
    pub fn with_instrument_file(mut self, file: Option<PathBuf>) -> Self {
        self.instrument_file = file;
        self
    }

    /// The application keeping the steps of the price fields in `file` (`cache/price_steps.json` next
    /// to the executable, [`price_step::file_in`]), starting with the ones kept there; without it, as
    /// at the start, they are kept until the App closes.
    pub fn with_price_step_file(mut self, file: Option<PathBuf>) -> Self {
        if let Some(path) = &file {
            match price_step::load(path) {
                Ok(steps) => self.price_steps = steps,
                Err(e) => tracing::warn!(
                    "gui.app: price_steps.load file=\"{}\" err=\"the file {e}\"",
                    path.display()
                ),
            }
        }
        self.price_step_file = file;
        self
    }

    /// Keeps the steps of the price fields for the next run once one was set.
    fn keep_price_steps(&mut self) {
        if !self.price_steps.take_changed() {
            return;
        }
        let Some(path) = &self.price_step_file else {
            return;
        };
        match price_step::save(path, &self.price_steps) {
            Ok(()) => tracing::info!("gui.app: price_steps.saved file=\"{}\"", path.display()),
            Err(e) => tracing::warn!(
                "gui.app: price_steps.saved=false file=\"{}\" err=\"{e}\"",
                path.display()
            ),
        }
    }

    /// The application starting processes with `launcher`.
    pub fn with_launcher(mut self, launcher: Arc<dyn Launcher>) -> Self {
        self.launcher = launcher;
        self
    }

    /// The application told what the start found about an update ([`startup::at_start`]): the
    /// notice of a roll-back, and the update to confirm once the first frame was drawn.
    pub fn with_update_start(mut self, report: StartReport) -> Self {
        if let Some(rolled) = report.rolled_back {
            let detail = format!("from={} to={} reason={}", rolled.from, rolled.to, rolled.reason);
            let kind = NoticeKind::Update(UpdateNotice::RolledBack {
                from: rolled.from,
                to: rolled.to,
                reason: rolled.reason,
            });
            self.notice(kind, None, None, None, detail);
        }
        self.update_layout = report.layout;
        self.update_confirm = report.confirm;
        self
    }

    /// Opens the dialog that installs the staged version (the About window's button).
    pub(crate) fn ask_install(&mut self) {
        if matches!(self.install, InstallFlow::Idle | InstallFlow::Failed(_)) {
            self.install = InstallFlow::Confirm { at_start: false };
        }
    }

    /// Hands the staged version to the apply step; the window closes once it reports.
    pub(crate) fn install_now(&mut self) {
        let (Some(layout), Some(staged)) = (self.updater.layout(), self.updater.staged()) else {
            self.install = InstallFlow::Failed(HandoffError::NotStaged);
            return;
        };
        tracing::info!(
            "gui.update: install.start from={} to={} logged_in={} open_orders={}",
            staged.from,
            staged.to,
            self.session().is_some(),
            self.orders.open_count()
        );
        self.install = match handoff::start(layout, staged, self.launcher.as_ref(), HANDOFF_WAIT) {
            Ok(handoff) => InstallFlow::Starting(handoff),
            Err(e) => {
                tracing::warn!("gui.update: install.failed err=\"{e}\"");
                InstallFlow::Failed(e)
            }
        };
    }

    /// Leaves the staged version for the next start.
    pub(crate) fn install_later(&mut self) {
        tracing::info!("gui.update: install.deferred note=\"installed at the next start\"");
        self.install = InstallFlow::Idle;
        self.install_deferred = true;
    }

    /// Closes the dialog without installing.
    pub(crate) fn close_install(&mut self) {
        self.install = InstallFlow::Idle;
    }

    /// Follows a started apply step: closes the window once it reports.
    pub(crate) fn poll_install(&mut self, ctx: &egui::Context) {
        let InstallFlow::Starting(handoff) = &mut self.install else {
            return;
        };
        match handoff.poll() {
            HandoffState::Waiting => ctx.request_repaint_after(Duration::from_millis(100)),
            HandoffState::Ready => {
                tracing::info!("gui.update: install.handed_over note=\"closing the window\"");
                self.install = InstallFlow::Closing;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            HandoffState::Failed(e) => {
                self.install = InstallFlow::Failed(e);
            }
        }
    }

    /// Confirms the update this version was started by, once its first frame was drawn.
    fn confirm_update(&mut self) {
        let (Some(record), Some(layout)) = (self.update_confirm.take(), self.update_layout.clone()) else {
            return;
        };
        match startup::confirm(&layout, &record) {
            Ok(true) => {
                tracing::info!("gui.update: updated from={} to={}", record.from, record.to);
                let (from, to) = (record.from.to_string(), record.to.to_string());
                let detail = format!("from={from} to={to}");
                self.notice(
                    NoticeKind::Update(UpdateNotice::Updated { from, to }),
                    None,
                    None,
                    None,
                    detail,
                );
                self.update_cleanup = startup::cleanup_in_background(layout, record.to);
            }
            Ok(false) => tracing::warn!(
                "gui.update: confirm.skipped from={} to={} note=\"the state no longer says applied\"",
                record.from,
                record.to
            ),
            Err(e) => tracing::warn!("gui.update: confirm.failed err=\"{e}\""),
        }
    }

    /// Texts of the current language.
    pub(crate) fn t(&self) -> &'static Texts {
        texts(self.lang)
    }

    pub fn session(&self) -> Option<&Session> {
        match &self.conn {
            Conn::Active(s) => Some(s),
            _ => None,
        }
    }

    /// Seconds left at `now` (unix microseconds) of the pause after a certificate failure, rounded
    /// up; `None` without a pause.
    pub(crate) fn cooldown_left_s(&self, now: u64) -> Option<u64> {
        let until = self.login.cooldown_until_us;
        (until > now).then(|| (until - now).div_ceil(1_000_000))
    }

    /// Pauses logins and update checks for [`TLS_COOLDOWN_US`] from `now`.
    fn start_cooldown(&mut self, now: u64, why: &str) {
        self.login.cooldown_until_us = now + TLS_COOLDOWN_US;
        tracing::warn!(
            "gui.app: cooldown.start seconds={} reason={why}",
            TLS_COOLDOWN_US / 1_000_000
        );
    }

    /// Shows `e` as the outcome of the last login; one of the server certificate starts the pause.
    fn set_login_error(&mut self, e: ClientError) {
        if matches!(e, ClientError::Tls(_)) {
            self.start_cooldown(now_us(), "login_certificate");
        }
        self.login.error = Some(e);
    }

    /// Checks the CA certificate candidates of the connection settings again, for `why` (the log),
    /// and keeps the outcome for the login card and the About window; returns whether it is usable.
    pub(crate) fn recheck_ca(&mut self, why: &str) -> bool {
        let c = &mut self.cfg.connection;
        c.recheck_ca(chrono::Utc::now());
        let fields = c.ca.log_fields(&c.ca_candidates);
        match c.ca.log_level() {
            LogLevel::Error => tracing::error!("gui.app: ca.check for={why} {fields}"),
            LogLevel::Warn => tracing::warn!("gui.app: ca.check for={why} {fields}"),
            LogLevel::Info => tracing::info!("gui.app: ca.check for={why} {fields}"),
        }
        c.ca.usable_path().is_some()
    }

    /// Starts logging in with the form's account and password and the connection settings. Nothing
    /// connects while logins pause, while the settings cannot be used, or when the CA certificate,
    /// checked again first, cannot be used: the login card then says why.
    pub fn start_login(&mut self) {
        let account = match parse_account(&self.login.account) {
            Ok(a) => a,
            Err(_) => {
                return;
            }
        };
        if let Some(left) = self.cooldown_left_s(now_us()) {
            tracing::info!("gui.app: login.paused seconds_left={left}");
            return;
        }
        if let Some(p) = &self.cfg.connection.problem {
            tracing::warn!("gui.app: login.refused reason=connection_settings what=\"{}\"", p.what);
            return;
        }
        self.login.error = None;
        if !self.recheck_ca("login") {
            tracing::warn!("gui.app: login.refused reason=ca");
            return;
        }
        let c = &self.cfg.connection;
        let Some(ca) = c.ca.usable_path().map(PathBuf::from) else {
            return;
        };
        let password = std::mem::take(&mut self.login.password);
        // Decided as the login starts and applied only when it succeeds, so a rejected password
        // is never saved.
        let save = if self.login.remember {
            CredentialsSave::Remember {
                account: account.to_string(),
                password: PresetPassword::new(password.clone()),
            }
        } else {
            CredentialsSave::Forget
        };
        let req = LoginRequest {
            addr: c.addr.clone(),
            backup_ports: c.backup_ports.clone(),
            trust: TrustAnchor::CaPemFile(ca.clone()),
            account,
            password,
        };
        tracing::info!(
            "gui.app: login.start addr={} backup_ports={} account={account} ca=\"{}\"",
            req.addr,
            ports_text(&req.backup_ports),
            ca.display()
        );
        match PendingLogin::start(req, self.waker.clone()) {
            Ok(p) => {
                self.conn = Conn::Connecting(p);
                self.credentials_save = Some(save);
            }
            Err(e) => {
                tracing::error!("gui.app: login.thread.failed err=\"{e}\"");
                self.login.error = Some(ClientError::from(e));
            }
        }
    }

    /// Where update connections go: while logged in (or reconnecting), the session's gateway and
    /// trust, first the address the session is logged in to (or was, while reconnecting) and then
    /// the other ports of its address and backup ports in their configured order
    /// ([`Session::update_targets`]); else the address of the connection settings with their backup
    /// ports, verified with the CA certificate the last check found usable. `None` while logged out
    /// with connection settings or a CA certificate that cannot be used.
    pub(crate) fn update_endpoint(&self) -> Option<Endpoint> {
        match &self.conn {
            Conn::Active(s) => {
                let (addr, backup_ports) = s.update_targets();
                Some(Endpoint::Gateway {
                    addr,
                    trust: s.trust.clone(),
                    backup_ports,
                })
            }
            Conn::Idle | Conn::Connecting(_) => {
                let c = &self.cfg.connection;
                if c.problem.is_some() {
                    return None;
                }
                let ca = c.ca.usable_path()?;
                Some(Endpoint::Gateway {
                    addr: c.addr.clone(),
                    trust: TrustAnchor::CaPemFile(ca.to_path_buf()),
                    backup_ports: c.backup_ports.clone(),
                })
            }
        }
    }

    /// Why no update connection can be opened while logged out.
    fn update_refusal(&self) -> UpdateFailure {
        if self.cfg.connection.problem.is_some() {
            UpdateFailure::Config
        } else {
            UpdateFailure::Ca
        }
    }

    /// Checks for a newer version (the About window's button): one connection, no retry. Nothing
    /// happens while logins and checks pause; logged out, the CA certificate is checked again first.
    pub(crate) fn check_for_update(&mut self) {
        if let Some(left) = self.cooldown_left_s(now_us()) {
            tracing::info!("gui.update: check.paused seconds_left={left}");
            return;
        }
        if self.session().is_none() && self.cfg.connection.problem.is_none() {
            self.recheck_ca("update_check");
        }
        self.start_update_check(false);
    }

    fn start_update_check(&mut self, automatic: bool) {
        match self.update_endpoint() {
            Some(endpoint) => self
                .updater
                .start_check(endpoint, self.lang, self.waker.clone(), automatic),
            None if automatic => {
                let why = if self.cfg.connection.problem.is_some() {
                    "the connection settings cannot be used"
                } else {
                    "the CA certificate cannot be used"
                };
                tracing::warn!("gui.update: check.skipped automatic=true reason=\"{why}\"");
            }
            None => {
                let failure = self.update_refusal();
                self.updater.refuse(failure);
                self.update_available = self.updater.newer_known();
            }
        }
    }

    /// Why a download cannot start, if it cannot (the About window's Download button).
    pub(crate) fn download_blocker(&self) -> Option<Blocker> {
        self.updater
            .download_blocker()
            .or_else(|| self.update_endpoint().is_none().then_some(Blocker::Connection))
    }

    /// Downloads the offered version (the About window's button); refused with the reason the
    /// window shows next to the disabled button.
    pub(crate) fn download_update(&mut self) -> Result<(), Blocker> {
        let Some(endpoint) = self.update_endpoint() else {
            let blocker = self.download_blocker().unwrap_or(Blocker::Connection);
            tracing::warn!("gui.update: download.refused reason={blocker:?}");
            return Err(blocker);
        };
        self.updater.start_download(endpoint, self.lang, self.waker.clone())
    }

    /// Stops the running download; what was downloaded stays for the next one.
    pub(crate) fn cancel_update_download(&mut self) {
        self.updater.cancel_download();
    }

    /// Takes what the update threads report and keeps the settings button's dot with it; a check or
    /// download that could not verify the server certificate starts the pause of logins and checks.
    pub(crate) fn poll_update(&mut self) {
        if self.updater.poll(&self.waker) {
            self.update_available = self.updater.newer_known();
        }
        if self.updater.take_certificate_failure() {
            self.start_cooldown(now_us(), "update_certificate");
        }
    }

    /// Shows the log file in the file manager (the login card's `打开日志目录`), so that it can be
    /// sent to the operator; a failure is kept for the card until the folder opens.
    pub(crate) fn open_log_folder(&mut self) {
        let Some(file) = self.log_file.clone() else {
            return;
        };
        match crate::ui::reveal_file(&file) {
            Ok(()) => {
                tracing::info!("gui.app: log.folder.opened file=\"{}\"", file.display());
                self.login.log_open_failed = None;
            }
            Err(e) => {
                tracing::warn!(
                    "gui.app: log.folder.open_failed file=\"{}\" err=\"{e}\"",
                    file.display()
                );
                self.login.log_open_failed = Some(e.to_string());
            }
        }
    }

    /// Abandons a running login; the login thread closes the session if it still succeeds.
    pub(crate) fn cancel_login(&mut self) {
        if matches!(self.conn, Conn::Connecting(_)) {
            tracing::info!("gui.app: login.cancelled");
            self.conn = Conn::Idle;
            self.refill_password();
        }
    }

    /// Closes the session and returns the window to its state before the login: orders,
    /// reports, notifications, the system announcements with their banners, every form and the
    /// replace in progress, filters, paging, the open
    /// report detail, the order form's live price, the chart (its viewport keeps its span), the
    /// running reading of the instrument master, the positions and plan tabs with their target and
    /// order windows, and the tasks are cleared; the left panel opens `交易` again, without its dot.
    /// The latest maintenance notice stays for the login screen while it lasts, and banners closed
    /// stay closed ([`Announcements::clear`]).
    /// The market data that belongs to no account stays for the next login to the same server
    /// ([`TradingApp::cache_server`]): the instrument master held, the latest prices of the
    /// positions' symbols and the bars of closed days kept from the chart's loads. Closing the
    /// connection ends its market-data subscription at the gateway, so no unsubscribe is sent. The
    /// login form keeps the account and gets the `.env` password back. The system log is kept. The
    /// columns hidden are already in their file for the account's next login
    /// ([`TradingApp::save_columns`]); until then every column shows.
    pub fn logout(&mut self) {
        if let Conn::Active(session) = std::mem::replace(&mut self.conn, Conn::Idle) {
            tracing::info!("gui.app: logout");
            session.close_in_background();
        }
        self.clear_session_data();
        self.refill_password();
    }

    /// Starts the market data afresh unless it comes from `server`, the address of the login
    /// that just succeeded, and records that server. Afresh, the instrument master starts with the
    /// codes and names kept on this computer ([`TradingApp::saved_instruments`]).
    fn keep_market_data_for(&mut self, server: &str) {
        if self.cache_server.as_deref() != Some(server) {
            self.instruments = self.saved_instruments();
            self.live.clear();
            self.bar_cache.clear();
            self.cache_server = Some(server.to_string());
        }
    }

    /// Returns everything received or entered during a session to its initial state, except the
    /// market data that belongs to no account ([`TradingApp::logout`]).
    fn clear_session_data(&mut self) {
        self.orders.clear();
        self.reports.clear();
        self.notices.clear();
        self.announcements.clear();
        self.order_form = OrderForm::default();
        self.order_feedback = None;
        self.replace_form = ReplaceForm::default();
        self.replace_feedback = None;
        self.finder = InstrumentFinder::default();
        self.amend = None;
        self.cancel_form = CancelForm::default();
        self.cancel_feedback = None;
        // A host's tab, when there is one, is the tab a session starts in.
        self.tab = if self.host_tab.is_some() {
            Tab::Host
        } else {
            Tab::Orders
        };
        self.side_tab = SideTab::Trade;
        self.trade_hint = false;
        self.tasks = TaskState::default();
        self.show_closed = false;
        self.order_filter = OrderFilter::default();
        self.report_filter = ReportFilter::default();
        self.report_page = 0;
        self.report_detail = None;
        self.orders_query = None;
        self.orders_query_sent_us = None;
        self.order_queries.clear();
        self.market = MarketWatch::default();
        self.instruments.end_session();
        self.instrument_schedule = InstrumentSchedule::default();
        // Dropping the running reading cancels it.
        self.instrument_load = None;
        self.positions = PositionsState::default();
        self.day_costs = DayCosts::default();
        self.fills = FillMarks::default();
        self.fills_load = None;
        self.refresh.reset();
        self.live.end_session();
        self.subs.reset();
        self.last_disconnect_us = 0;
        self.target_dialog = None;
        self.target_changes.clear();
        self.ticket = None;
        self.chart = self.chart_view.chart(self.chart.viewport().span, self.chart.retry_us());
        // Dropping the running load cancels it.
        self.chart_load = None;
        self.right_clicks = RightClicks::default();
        self.hidden_columns = HiddenColumns::default();
        self.columns_account = None;
    }

    /// Puts the `.env` password back into an empty form, ready for the next login.
    fn refill_password(&mut self) {
        if self.login.password.is_empty() {
            self.login.password = self.cfg.password.as_str().to_string();
        }
    }

    /// Takes a finished login, if any.
    fn poll_login(&mut self) {
        let Conn::Connecting(pending) = &self.conn else {
            return;
        };
        match pending.poll() {
            None => {}
            Some(Ok(session)) => {
                self.clear_session_data();
                // The login's (primary) address names the server, also when the login went through
                // one of its backup ports.
                let server = session.addr.clone();
                self.keep_market_data_for(&server);
                self.load_columns(session.account().map(|a| a.to_string()));
                self.conn = Conn::Active(session);
                if let Some(save) = self.credentials_save.take() {
                    self.save_credentials(save);
                }
            }
            Some(Err(e)) => {
                tracing::warn!("gui.app: login.failed err=\"{e}\"");
                self.credentials_save = None;
                self.set_login_error(e);
                self.conn = Conn::Idle;
                self.refill_password();
            }
        }
    }

    /// Applies what a successful login does with the saved account and password: remembers them,
    /// or clears a saved password. The settings in memory follow what was saved, so the password
    /// put back after a logout is the one now in `.env`. The password never reaches the log.
    fn save_credentials(&mut self, save: CredentialsSave) {
        let (what, pairs) = match &save {
            CredentialsSave::Remember { account, password } => (
                "remember",
                vec![(ACCOUNT_KEY, account.as_str()), (PASSWORD_KEY, password.as_str())],
            ),
            // Nothing saved, nothing to clear.
            CredentialsSave::Forget if !self.cfg.password.is_set() => return,
            CredentialsSave::Forget => ("forget", vec![(PASSWORD_KEY, "")]),
        };
        match self.cfg.env_store.save_keys(&pairs) {
            EnvSave::Saved { path, how } => {
                tracing::info!(
                    "gui.app: credentials.saved what={what} account={} how={how} path=\"{}\"",
                    self.login.account.trim(),
                    path.display()
                );
                match save {
                    CredentialsSave::Remember { account, password } => {
                        self.cfg.account = account;
                        self.cfg.password = password;
                    }
                    CredentialsSave::Forget => self.cfg.password = PresetPassword::default(),
                }
            }
            EnvSave::Skipped(reason) => {
                tracing::info!("gui.app: credentials.not_saved what={what} reason=\"{reason}\"");
            }
            EnvSave::Failed { path, error } => tracing::warn!(
                "gui.app: credentials.save_failed what={what} path=\"{}\" err=\"{error}\"",
                path.display()
            ),
        }
    }

    /// Applies every queued event.
    fn drain_events(&mut self) {
        loop {
            let Some(ev) = self.session().and_then(Session::next_event) else {
                return;
            };
            self.handle_event(ev);
        }
    }

    /// Adds a notice, with what the order list says about its order at this moment and the name the
    /// instrument master gives its symbol.
    fn notice(
        &mut self,
        kind: NoticeKind,
        client_order_id: Option<String>,
        order_id: Option<u64>,
        client_ref: Option<u32>,
        detail: String,
    ) {
        let order = self
            .orders
            .find_for_message(client_order_id.as_deref(), order_id, client_ref)
            .map(|row| {
                let mut brief = row.brief();
                brief.name = self.instruments.name(&brief.symbol).map(str::to_string);
                brief
            });
        self.notices.push(Notice {
            ts_us: now_us(),
            kind,
            client_order_id,
            order_id,
            client_ref,
            order,
            detail,
        });
    }

    fn handle_event(&mut self, ev: Event) {
        match ev {
            Event::LoggedIn {
                session_id,
                reconnect,
                server_time_ms,
            } => {
                tracing::info!(
                    "gui.app: logged_in session_id={session_id} reconnect={reconnect} server_time_ms={server_time_ms}"
                );
                if let Conn::Active(s) = &mut self.conn {
                    s.note_login();
                }
                self.refresh_orders();
                self.read_day_fills();
                self.refresh.on_logged_in(now_us());
                // The instrument master is read now; a reconnect may have missed a new version.
                self.instrument_schedule.on_logged_in(now_us());
                // The SDK has subscribed its desired set again; symbols refused before may fit now.
                self.subs.on_logged_in();
                self.replan_subscriptions();
                // Bars pushed while the connection was down are missing; read the day again.
                if reconnect {
                    if let Some(req) = self.chart.reload(now_us()) {
                        self.start_chart_load(req);
                    }
                }
            }
            Event::Exec(e) => self.on_exec(&e),
            Event::OrderStatus(s) => self.on_status(s),
            Event::Reject(r) if r.ref_msg_type == MsgType::InstrumentsRequest.as_u8() => {
                // The reading of the instrument master takes it as its answer; a server without the
                // master (4004) is no notice.
                tracing::info!(
                    "gui.app: instruments.rejected code={} request_id={} text=\"{}\"",
                    r.code,
                    r.client_ref,
                    r.text
                );
            }
            Event::Reject(r) => {
                tracing::warn!(
                    "gui.app: reject code={} ref_msg_type=0x{:02X} ref={} text=\"{}\"",
                    r.code,
                    r.ref_msg_type,
                    r.client_ref,
                    r.text
                );
                if r.client_ref != 0 {
                    for feedback in [
                        &mut self.order_feedback,
                        &mut self.replace_feedback,
                        &mut self.cancel_feedback,
                    ] {
                        settle(feedback, |client_ref, _| client_ref == r.client_ref);
                    }
                    self.on_amend_cancel_refused(|a| a.cancel_ref() == Some(r.client_ref));
                }
                let row = self.orders.apply_reject(&r).and_then(|i| self.orders.row(i));
                let order_id = row.and_then(|o| o.order_id);
                let cl = row.map(|o| o.client_order_id.clone()).filter(|c| !c.is_empty());
                let client_ref = (r.client_ref != 0).then_some(r.client_ref);
                self.on_risk_refusal(r.code);
                // A refused target change carries no request ID.
                if r.ref_msg_type == MsgType::TargetSet.as_u8() && r.client_ref == 0 {
                    self.on_target_reject(r.code);
                }
                self.notice(
                    NoticeKind::Reject {
                        code: r.code,
                        ref_msg_type: r.ref_msg_type,
                    },
                    cl,
                    order_id,
                    client_ref,
                    r.text,
                );
            }
            Event::Notification(n) if kunlun_client::is_risk_changed(&n) => {
                // A signal to read the risk plan again, not a notice.
                let named = kunlun_client::risk_changed(&n).map_or_else(
                    || format!("text=\"{}\"", n.text),
                    |c| format!("day={} version={}", c.day, c.version),
                );
                tracing::info!("gui.app: risk.changed {named}");
                self.refresh.on_risk_signal();
            }
            Event::Notification(n) if kunlun_client::is_task_changed(&n) => {
                // A signal to read the tasks again; the notices come from comparing the lists.
                let named = kunlun_client::task_changed(&n).map_or_else(
                    || format!("text=\"{}\"", n.text),
                    |c| {
                        format!(
                            "generation={} ids={}",
                            c.generation,
                            c.ids.iter().map(u64::to_string).collect::<Vec<_>>().join(",")
                        )
                    },
                );
                tracing::info!("gui.app: tasks.changed {named}");
                self.refresh.on_task_signal();
            }
            Event::Notification(n) if kunlun_client::is_announcement(&n) => self.on_announcement(n),
            Event::Notification(n) => {
                tracing::info!(
                    "gui.app: notification kind={} market={:?} text=\"{}\"",
                    n.kind,
                    n.market,
                    n.text
                );
                self.notice(
                    NoticeKind::Server {
                        kind: n.kind,
                        market: n.market,
                    },
                    None,
                    None,
                    None,
                    n.text,
                );
            }
            Event::QueryResult { request_id, result } => self.on_query_result(request_id, result),
            Event::Disconnected { reason } => {
                tracing::warn!("gui.app: disconnected reason={reason:?}");
                self.orders_query = None;
                self.orders_query_sent_us = None;
                self.fills.on_disconnected();
                self.last_disconnect_us = now_us();
                self.refresh.on_disconnected();
                self.market.on_disconnected();
                let detail = format!("{reason:?}");
                self.notice(NoticeKind::Disconnected(reason), None, None, None, detail);
            }
            Event::Reconnecting {
                attempt,
                delay,
                last_error,
            } => {
                let last = last_error.map(|e| e.to_string()).unwrap_or_default();
                tracing::info!(
                    "gui.app: reconnecting attempt={attempt} delay_ms={} last_error=\"{last}\"",
                    delay.as_millis()
                );
            }
            Event::BackfillDone {
                since_reply_seq,
                replayed,
            } => {
                tracing::info!("gui.app: backfill.done since_reply_seq={since_reply_seq} replayed={replayed}");
            }
            Event::SubscribeResult(r) => {
                let active: Vec<&str> = r.active.iter().map(|i| i.symbol.as_str()).collect();
                if r.status == 0 && r.rejected.is_empty() {
                    tracing::info!("gui.app: market.result request_id={} active={active:?}", r.request_id);
                } else {
                    let rejected: Vec<String> = r
                        .rejected
                        .iter()
                        .map(|x| format!("{}:{}", x.item.symbol, x.reason))
                        .collect();
                    tracing::warn!(
                        "gui.app: market.result request_id={} status={} active={active:?} rejected={rejected:?}",
                        r.request_id,
                        r.status
                    );
                }
                self.market.on_result(&r);
                // Symbols over the connection's limit leave the desired set and show the server's price.
                let refused = limit_refusals(&r);
                if !refused.is_empty() {
                    let unsubscribe = self.subs.on_rejected(&refused);
                    tracing::warn!("gui.app: market.limit refused={refused:?}");
                    self.send_subscriptions(&SubsDiff {
                        subscribe: Vec::new(),
                        unsubscribe,
                    });
                }
            }
            Event::MarketData(d) => {
                tracing::debug!(
                    "gui.app: market.data sym={} day={} close={} end_us={} final={}",
                    d.symbol,
                    d.trading_day,
                    d.close,
                    d.bar_end_us,
                    d.is_final
                );
                self.live.on_data(&d, now_us());
                if self.market.on_data(&d) {
                    if let Some(req) = self.chart.on_data(&d, now_us()) {
                        tracing::info!("gui.app: chart.reload {} reason=pushed_value", load_fields(&req));
                        self.start_chart_load(req);
                    }
                }
            }
            Event::MarketNotice(n) => {
                tracing::info!(
                    "gui.app: market.notice kind={} market={:?} state={} sym={} until_us={} text=\"{}\"",
                    n.kind,
                    n.market,
                    n.state,
                    n.symbol,
                    n.until_us,
                    n.text
                );
                self.market.on_notice(&n);
                if let Some(head) = kunlun_client::instruments_notice(&n) {
                    self.on_instruments_notice(head.trading_day, head.rev, now_us());
                }
            }
            Event::BarsResult { request_id, result } => {
                // The chart reads its bars with `bars_all`, which never produces this event.
                tracing::debug!(
                    "gui.app: bars.page.unrequested request_id={request_id} ok={}",
                    result.is_ok()
                );
            }
            Event::UndecodableFrame { msg_type, error } => {
                tracing::warn!("gui.app: frame.undecodable msg_type=0x{msg_type:02X} err=\"{error}\"");
                self.notice(NoticeKind::Undecodable { msg_type }, None, None, None, error);
            }
            Event::Closed { error } => {
                match &error {
                    Some(e) => tracing::warn!("gui.app: closed err=\"{e}\""),
                    None => tracing::info!("gui.app: closed"),
                }
                // The login panel shows why the session ended; everything else is cleared.
                self.logout();
                if let Some(e) = error {
                    self.set_login_error(e);
                }
            }
        }
    }

    fn on_status(&mut self, s: OrderStatus) {
        if s.client_ref != 0 {
            settle(&mut self.order_feedback, |client_ref, _| client_ref == s.client_ref);
            if s.reject_code != 0 {
                self.on_amend_cancel_refused(|a| a.cancel_ref() == Some(s.client_ref));
            }
        }
        let queue = QueueStatus::parse(&s);
        // A cancel or an amendment done in the queue is answered by the order's status.
        match &queue {
            Some(QueueStatus::CanceledInQueue) => {
                settle(&mut self.cancel_feedback, |_, target| target == Some(s.order_id))
            }
            Some(QueueStatus::Queued(q)) if q.replaced => {
                settle(&mut self.replace_feedback, |_, target| target == Some(s.order_id))
            }
            _ => {}
        }
        let row = self.orders.apply_status(&s);
        self.query_wanted_orders();
        self.on_risk_refusal(s.reject_code);
        if let Some(status) = queue {
            tracing::info!(
                "gui.app: order.queue oid={} clordid={} ref={} status={:?} code={} text=\"{}\"",
                s.order_id,
                s.client_order_id,
                s.client_ref,
                s.ord_status,
                s.reject_code,
                s.text
            );
            // The order list shows a queued order with when it is sent, one cancelled in the queue
            // as cancelled and one amended in the queue with its new terms; only an expiry and a
            // rejection when it was sent, whose reasons the list does not show, are notices.
            if matches!(&status, QueueStatus::Queued(_) | QueueStatus::CanceledInQueue) {
                return;
            }
            let order_id = row.and_then(|i| self.orders.row(i)).and_then(|o| o.order_id);
            let cl = (!s.client_order_id.is_empty()).then_some(s.client_order_id);
            let client_ref = (s.client_ref != 0).then_some(s.client_ref);
            self.notice(
                NoticeKind::Queue {
                    status,
                    code: s.reject_code,
                },
                cl,
                order_id,
                client_ref,
                s.text,
            );
            return;
        }
        if s.reject_code == 0 {
            tracing::info!(
                "gui.app: order.status oid={} clordid={} ref={} status={:?}",
                s.order_id,
                s.client_order_id,
                s.client_ref,
                s.ord_status
            );
            return;
        }
        tracing::warn!(
            "gui.app: order.rejected oid={} clordid={} ref={} code={} text=\"{}\"",
            s.order_id,
            s.client_order_id,
            s.client_ref,
            s.reject_code,
            s.text
        );
        let order_id = row.and_then(|i| self.orders.row(i)).and_then(|o| o.order_id);
        let cl = (!s.client_order_id.is_empty()).then_some(s.client_order_id);
        let client_ref = (s.client_ref != 0).then_some(s.client_ref);
        self.notice(
            NoticeKind::OrderRejected { code: s.reject_code },
            cl,
            order_id,
            client_ref,
            s.text,
        );
    }

    /// A system announcement (notification kind 8): a new one, a later revision and an early end of
    /// one held are listed, a repeat and the end of one not held are not ([`Announcements::on_wire`]).
    /// The row carries the announcement's start as its time (an end the time it arrived) and the
    /// JSON as the server's text. A text that cannot be read is listed as a plain notification.
    fn on_announcement(&mut self, n: kunlun_client::Notification) {
        let Some(a) = kunlun_client::announcement(&n) else {
            tracing::warn!("gui.app: announce.unreadable kind={} text=\"{}\"", n.kind, n.text);
            self.notice(
                NoticeKind::Server {
                    kind: n.kind,
                    market: n.market,
                },
                None,
                None,
                None,
                n.text,
            );
            return;
        };
        let now = now_us();
        let change = self.announcements.on_wire(a.clone(), ms_of(now));
        tracing::info!(
            "gui.app: announce id={} occ={} rev={} state={} flash={} code={} sev={} end_ms={} change={change:?}",
            a.id,
            a.occ.as_deref().unwrap_or("-"),
            a.rev,
            a.state.as_str(),
            a.flash,
            a.code_text(),
            a.sev.as_str(),
            a.end_ms.map_or_else(|| "-".to_string(), |e| e.to_string())
        );
        if !change.listed() {
            return;
        }
        let start_us = a
            .start_ms
            .and_then(|s| u64::try_from(s).ok())
            .map(|s| s.saturating_mul(1_000));
        let ts_us = if change == Change::Ended {
            now
        } else {
            start_us.unwrap_or(now)
        };
        let notice = Notice {
            ts_us,
            kind: NoticeKind::Announcement(Box::new(a)),
            client_order_id: None,
            order_id: None,
            client_ref: None,
            order: None,
            detail: n.text,
        };
        self.notices.push(notice);
    }

    /// A rejection with `code`: a refusal of risk control (5015–5019) asks for the risk plan again.
    fn on_risk_refusal(&mut self, code: u16) {
        if let Some(kind) = RiskRefusalKind::from_code(code) {
            tracing::info!("gui.app: risk.refused code={code} kind={kind:?} note=\"the risk plan is read again\"");
            self.refresh.on_risk_signal();
        }
    }

    fn on_exec(&mut self, e: &ExecEvent) {
        // A cancel or replace is answered by a report of its kind about the target order.
        let (order_id, cancel, replace) = match &e.report {
            DecodedReport::Exec(er) => (
                er.order_id,
                matches!(er.exec_type, ExecType::PendingCancel | ExecType::Canceled),
                matches!(er.exec_type, ExecType::PendingReplace | ExecType::Replaced),
            ),
            DecodedReport::CancelReject(cr) => (
                cr.order_id,
                cr.response_to == CxlRejResponseTo::Cancel,
                cr.response_to == CxlRejResponseTo::Replace,
            ),
        };
        if cancel {
            settle(&mut self.cancel_feedback, |_, target| target == Some(order_id));
        }
        if let DecodedReport::CancelReject(cr) = &e.report {
            if cr.response_to == CxlRejResponseTo::Cancel && !e.duplicate {
                self.on_amend_cancel_refused(|a| a.cancel_ref().is_some() && a.order_id == cr.order_id);
            }
        }
        if replace {
            settle(&mut self.replace_feedback, |_, target| target == Some(order_id));
        }
        self.reports.push(e);
        // A fill seen before (a duplicate, the reconnect's backfill) is one mark, by its ExecID.
        if let DecodedReport::Exec(er) = &e.report {
            self.fills.take(er);
        }
        let row = self.orders.apply_exec(e);
        if e.duplicate {
            return;
        }
        // The position service books fills from its own copy of the reports, a little later.
        if let DecodedReport::Exec(er) = &e.report {
            if matches!(er.exec_type, ExecType::Trade | ExecType::TradeCancel) {
                self.refresh.on_trade(now_us());
            }
        }
        let order_id = row.and_then(|i| self.orders.row(i)).and_then(|r| r.order_id);
        match &e.report {
            DecodedReport::Exec(er) if er.exec_type == ExecType::Rejected => {
                let text = er.text.clone().unwrap_or_default();
                let kind = NoticeKind::ExecRejected {
                    code: code_in_fix_text(&text),
                };
                self.notice(kind, Some(er.client_order_id.clone()), order_id, None, text);
            }
            DecodedReport::CancelReject(cr) => {
                let kind = NoticeKind::CancelRejected {
                    replace: cr.response_to == CxlRejResponseTo::Replace,
                    code: code_in_fix_text(&cr.text),
                };
                self.notice(kind, Some(cr.client_order_id.clone()), order_id, None, cr.text.clone());
            }
            DecodedReport::Exec(_) => {}
        }
    }

    fn on_query_result(&mut self, request_id: u32, result: Result<QueryResult, ClientError>) {
        if let Some(kind) = self.refresh.kind_of(request_id) {
            self.refresh.on_answer(kind);
            self.on_positions_answer(kind, request_id, result);
            return;
        }
        if self.target_changes.remove(&request_id) {
            self.on_target_answer(request_id, result);
            return;
        }
        if self
            .fills
            .on_answer(request_id, result.as_ref().is_ok_and(QueryResult::is_ok))
        {
            self.on_day_fills(request_id, result);
            return;
        }
        if self.order_queries.remove(&request_id) {
            match result {
                Ok(r) if r.is_ok() => {
                    tracing::info!(
                        "gui.app: order.snapshot request_id={request_id} count={}",
                        r.orders.len()
                    );
                    self.orders.apply_snapshot(&r.orders);
                }
                Ok(r) => tracing::warn!(
                    "gui.app: order.query.failed request_id={request_id} status={}",
                    r.status
                ),
                Err(e) => tracing::warn!("gui.app: order.query.failed request_id={request_id} err=\"{e}\""),
            }
            return;
        }
        if self.orders_query != Some(request_id) {
            return;
        }
        self.orders_query = None;
        self.orders_query_sent_us = None;
        match result {
            Ok(r) if r.is_ok() => {
                tracing::info!("gui.app: orders.snapshot count={} parts={}", r.orders.len(), r.parts);
                self.orders.apply_snapshot(&r.orders);
            }
            Ok(r) => tracing::warn!("gui.app: orders.query.failed status={}", r.status),
            Err(e) => tracing::warn!("gui.app: orders.query.failed err=\"{e}\""),
        }
    }

    /// Takes the answer to the positions and plan tabs' query of `kind`; new positions, targets or
    /// symbols of the risk plan change the symbols the tabs subscribe, and new positions the chart's
    /// 1dEC lines.
    fn on_positions_answer(&mut self, kind: RefreshKind, request_id: u32, result: Result<QueryResult, ClientError>) {
        if kind == RefreshKind::Tasks {
            self.on_tasks_answer(request_id, result);
            return;
        }
        match result {
            Ok(r) => {
                let (status, parts) = (r.status, r.parts);
                let plan_rows = r.risk_plan.as_ref().map_or(0, |p| p.pools.len() + p.symbols.len());
                let rows = r.positions.len() + r.pnl.len() + r.targets.len() + r.cash.len() + plan_rows;
                if status == 0 {
                    tracing::debug!(
                        "gui.app: positions.answer kind={kind:?} request_id={request_id} rows={rows} parts={parts}"
                    );
                } else {
                    tracing::warn!("gui.app: positions.answer kind={kind:?} request_id={request_id} status={status}");
                }
                let changed = self.positions.on_answer(kind, r);
                if kind == RefreshKind::Plan {
                    self.on_plan_answer(changed, now_us());
                }
                if changed && kind == RefreshKind::Positions {
                    self.day_costs
                        .take(&self.positions.rows(&self.live, now_us(), self.last_disconnect_us));
                }
                if changed && !matches!(kind, RefreshKind::Cash | RefreshKind::Pnl) {
                    self.replan_subscriptions();
                }
            }
            Err(e) => {
                tracing::warn!("gui.app: positions.answer.failed kind={kind:?} request_id={request_id} err=\"{e}\"")
            }
        }
    }

    /// Takes the answer to the tasks query: a new list adds a notice for every task newly assigned
    /// and every task that reached a final status, and brings the subscriptions to its symbols.
    /// While the tasks tab is open its title stays without the warning colour.
    fn on_tasks_answer(&mut self, request_id: u32, result: Result<QueryResult, ClientError>) {
        let r = match result {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!("gui.app: tasks.answer.failed request_id={request_id} err=\"{e}\"");
                return;
            }
        };
        let (status, generation) = (r.status, r.tasks.as_ref().map_or(0, |t| t.header.generation));
        let answer = self.tasks.on_answer(r, now_us());
        match (self.tasks.failure(), self.tasks.tasks()) {
            (Some(TaskFailure::Unreadable), _) => {
                tracing::warn!("gui.app: tasks.answer request_id={request_id} status=0 unreadable")
            }
            (Some(_), _) => tracing::warn!("gui.app: tasks.answer request_id={request_id} status={status}"),
            (None, None) => tracing::info!("gui.app: tasks.answer request_id={request_id} status={status} not_served"),
            (None, Some(t)) if answer.changed => tracing::info!(
                "gui.app: tasks.answer request_id={request_id} generation={generation} tasks={} open={} notices={}",
                t.entries.len(),
                self.tasks.open_count(),
                answer.notices.len()
            ),
            (None, Some(_)) => {
                tracing::debug!("gui.app: tasks.answer request_id={request_id} generation={generation} unchanged")
            }
        }
        for mut n in answer.notices {
            // A task without a name shows the instrument master's; the task itself is not changed.
            if n.symbol_name.as_deref().is_none_or(|s| s.trim().is_empty()) {
                n.symbol_name = self.instruments.name(&n.symbol).map(str::to_string);
            }
            let what = match n.kind {
                TaskNoticeKind::Assigned => "assigned".to_string(),
                TaskNoticeKind::Ended(status) => status.as_str().to_string(),
            };
            let detail = format!(
                "task_id={} rev={} market={} symbol={} {what}",
                n.task_id,
                n.rev,
                n.market.as_str(),
                n.symbol
            );
            tracing::info!("gui.app: tasks.notice {detail}");
            self.notice(NoticeKind::Task(n), None, None, None, detail);
        }
        if self.side_tab == SideTab::Tasks {
            self.tasks.on_opened();
        }
        if answer.changed {
            self.replan_subscriptions();
        }
    }

    /// After a risk plan query was answered (`changed`: with another plan) or timed out at `now`:
    /// logs a new plan, and asks for the plan again from 08:01 every 30 s while it is not of today's
    /// risk day with its baseline.
    fn on_plan_answer(&mut self, changed: bool, now: u64) {
        let today = shanghai_day(now).unwrap_or_default();
        let risk = &self.positions.risk;
        if let Some(p) = risk.plan().filter(|_| changed) {
            let day = p.header.day.map_or_else(|| "-".to_string(), |d| d.to_string());
            tracing::info!(
                "gui.app: risk.plan day={day} ready={} version={} synced_us={} pools={} symbols={} current={}",
                p.header.ready,
                p.header.version,
                p.header.synced_us,
                p.pools.len(),
                p.symbols.len(),
                risk.current(today).is_some()
            );
        }
        let waits = risk.waits_for_day(today);
        self.refresh.on_plan(!waits, now);
    }

    /// Sends the positions tab's query of `kind` at `now_us`.
    fn send_positions_query(&mut self, kind: RefreshKind, now_us: u64) {
        let Some(session) = self.session() else {
            return;
        };
        match session.query(kind.query_kind()) {
            Ok(id) => {
                tracing::debug!("gui.app: positions.query.sent kind={kind:?} request_id={id}");
                self.refresh.on_sent(kind, id, now_us);
            }
            Err(e) => tracing::warn!("gui.app: positions.query.not_sent kind={kind:?} err=\"{e}\""),
        }
    }

    /// Sends what the positions and plan tabs' schedule has due at `now_us`: drops the queries
    /// unanswered for too long, sends positions, targets, cash, the account's PnL, the risk plan
    /// and the tasks (each kind not while one is in flight) and, every 60 s, `Query Orders`
    /// ([`TradingApp::refresh_orders_if_idle`]); clears the latest
    /// prices on a new Shanghai day. Returns how long until something is due, a query times out,
    /// a latest price turns stale or an order sent from here stops counting as working. Does
    /// nothing while not logged in.
    pub(crate) fn sync_positions(&mut self, now_us: u64) -> Option<Duration> {
        if !matches!(self.conn, Conn::Active(_)) {
            return None;
        }
        for kind in self.refresh.timed_out(now_us) {
            tracing::warn!("gui.app: positions.query.timeout kind={kind:?}");
            match kind {
                RefreshKind::Plan => {
                    self.positions.on_timeout(kind);
                    self.on_plan_answer(false, now_us);
                }
                RefreshKind::Tasks => self.tasks.on_timeout(),
                _ => self.positions.on_timeout(kind),
            }
        }
        let due = self.refresh.due(now_us);
        if due.new_day {
            tracing::info!("gui.app: positions.new_day prices_cleared=true");
            self.live.clear();
        }
        for kind in due.send {
            self.send_positions_query(kind, now_us);
        }
        if due.orders {
            self.refresh_orders_if_idle(now_us);
        }
        let pending = pending_expiry_in(self.orders.rows(false), now_us, self.last_disconnect_us);
        let stale = self.live.stale_in(now_us, self.last_disconnect_us);
        [self.refresh.next_wake(now_us), pending, stale]
            .into_iter()
            .flatten()
            .min()
            .map(Duration::from_micros)
    }

    /// Brings the subscriptions to the symbols of the positions, the targets, the risk plan and the
    /// tasks in progress as they are now.
    fn replan_subscriptions(&mut self) {
        let rows = rows(
            &self.positions.snapshots,
            &self.positions.targets,
            &self.live,
            now_us(),
            self.last_disconnect_us,
        );
        self.subs
            .set_positions(position_candidates(&rows, self.positions.risk.plan()));
        self.subs.set_tasks(self.tasks.symbols());
        let diff = self.subs.plan();
        self.send_subscriptions(&diff);
    }

    /// Sends the unsubscribe and then the subscribe request of `diff`, each when it lists a symbol.
    /// While reconnecting a call fails with `Closed`, but the SDK's desired set changes all the
    /// same and is sent after the next login.
    fn send_subscriptions(&self, diff: &SubsDiff) {
        let Some(session) = self.session().filter(|_| !diff.is_empty()) else {
            return;
        };
        if !diff.unsubscribe.is_empty() {
            let syms = diff.unsubscribe.join(",");
            match session.unsubscribe_symbols(&diff.unsubscribe) {
                Ok(id) => tracing::info!("gui.app: market.unsubscribe syms={syms} request_id={id}"),
                Err(e) => tracing::info!("gui.app: market.unsubscribe.deferred syms={syms} err=\"{e}\""),
            }
        }
        if !diff.subscribe.is_empty() {
            let syms = diff.subscribe.join(",");
            match session.subscribe_symbols(&diff.subscribe) {
                Ok(id) => tracing::info!("gui.app: market.subscribe syms={syms} request_id={id}"),
                Err(e) => tracing::info!("gui.app: market.subscribe.deferred syms={syms} err=\"{e}\""),
            }
        }
    }

    /// The row of the A-share `symbol` the target and order windows read at `now_us`, listed on a
    /// tab or not, and the rows of every position and target.
    fn window_rows(&self, symbol: &str, now_us: u64) -> (PositionRow, Vec<PositionRow>) {
        let all = rows(
            &self.positions.snapshots,
            &self.positions.targets,
            &self.live,
            now_us,
            self.last_disconnect_us,
        );
        let row = symbol_row(
            &all,
            &self.positions.targets,
            &self.live,
            symbol,
            now_us,
            self.last_disconnect_us,
        );
        (row, all)
    }

    /// What the target dialog of `symbol` previews a target of `side` with at `now_us`, and the
    /// symbol's row.
    pub(crate) fn dialog_inputs(&self, symbol: &str, side: Side, now_us: u64) -> (DialogInputs, PositionRow) {
        let (row, all) = self.window_rows(symbol, now_us);
        let open = self.orders.rows(false);
        let latest = row.live.price;
        let same = working(
            open.iter().copied(),
            symbol,
            side,
            now_us,
            self.last_disconnect_us,
            latest,
        );
        let other = working(
            open.iter().copied(),
            symbol,
            opposite(side),
            now_us,
            self.last_disconnect_us,
            latest,
        );
        let sells = if side == Side::Sell { same } else { other };
        let inputs = DialogInputs {
            latest,
            plan: self.plan_price(&row, now_us),
            legs: self
                .positions
                .target_of(Market::CnA, symbol)
                .map(Legs::of)
                .unwrap_or_default(),
            same,
            opposite: other,
            equity: equity(cny_cash(&self.positions.cash), &all),
            sellable: sell_cap(
                row.qty(),
                row.q_open(),
                self.positions.sold_today(Market::CnA, symbol),
                sells.shares,
            ),
        };
        (inputs, row)
    }

    /// What the order window of `symbol` reads at `now_us`, and the symbol's row. The cash is left
    /// out once the last cash query failed, so the cash check never runs on a figure kept from
    /// before; the risk plan is read only while it is of today's risk day with its baseline.
    pub(crate) fn ticket_inputs(&self, symbol: &str, now_us: u64) -> (TicketInputs, PositionRow) {
        let (row, all) = self.window_rows(symbol, now_us);
        let open = self.orders.rows(false);
        let latest = row.live.price;
        let (buy, sell) = both_sides(open.iter().copied(), symbol, now_us, self.last_disconnect_us, latest);
        let inputs = TicketInputs {
            latest,
            plan: self.plan_price(&row, now_us).map(|p| p.price),
            buy,
            sell,
            targets_known: self.positions.targets_known(),
            target: self.positions.target_of(Market::CnA, symbol).cloned(),
            qty: row.qty(),
            q_open: row.q_open(),
            equity: equity(cny_cash(&self.positions.cash), &all),
            cash: self.positions.current_cash().cloned(),
            unreported_buys: unreported_buys(open.iter().copied(), now_us, self.last_disconnect_us),
            risk: shanghai_day(now_us)
                .and_then(|today| self.positions.risk.current(today))
                .and_then(|plan| ticket_risk(plan, Market::CnA, symbol)),
        };
        (inputs, row)
    }

    /// The base of the new order form's quantity shortcuts for the A-share `symbol` at `now_us`: the
    /// target quantity in lots of the symbol's plan for today at the plan's previous close
    /// ([`crate::model::qty_shortcuts::plan_lots`]).
    pub(crate) fn qty_base(&self, symbol: &str, now_us: u64) -> Result<u64, BaseOff> {
        let target = self.positions.target_of(Market::CnA, symbol).filter(|t| t.has_target());
        if target.is_none() {
            return Err(BaseOff::NoPlan);
        }
        let (row, _) = self.window_rows(symbol, now_us);
        plan_lots(
            target,
            self.plan_price(&row, now_us).map(|p| p.price),
            shanghai_day(now_us).unwrap_or_default(),
        )
    }

    /// The price the plan of `row` is worked out at, at `now_us`: the previous close of its day
    /// ([`row_plan_price`]), as on the plan tab.
    fn plan_price(&self, row: &PositionRow, now_us: u64) -> Option<PlanPrice> {
        row_plan_price(
            row,
            &self.live,
            &self.instruments,
            shanghai_day(now_us).unwrap_or_default(),
        )
    }

    /// Opens the target dialog of `symbol` at `now_us` unless one is open, and asks for the day's
    /// orders again ([`TradingApp::refresh_orders_if_idle`]) so that the working orders count the
    /// orders other terminals left in the off-hours queue.
    pub(crate) fn open_target_dialog(&mut self, symbol: &str, now_us: u64) {
        if self.target_dialog.is_some() {
            return;
        }
        let row = self.positions.target_of(Market::CnA, symbol).cloned();
        tracing::info!(
            "gui.app: target.dialog sym={symbol} base_rev={}",
            row.as_ref().map_or(0, |r| r.rev)
        );
        self.target_dialog = Some(TargetDialog::open(symbol, row));
        self.refresh_orders_if_idle(now_us);
    }

    /// Opens the dialog of a new target at `now_us` unless one is open (the plan tab's `＋目标`): its
    /// code field starts with the new order form's A-share symbol, or empty. The day's orders are
    /// asked for again as [`TradingApp::open_target_dialog`] does.
    pub(crate) fn open_new_target_dialog(&mut self, now_us: u64) {
        if self.target_dialog.is_some() {
            return;
        }
        let code = market_symbol(&self.order_form.symbol).unwrap_or_default();
        let dialog = TargetDialog::new_target(code.as_str(), |s| self.positions.target_of(Market::CnA, s).cloned());
        tracing::info!("gui.app: target.dialog.new code={code} base_rev={}", dialog.base_rev());
        self.target_dialog = Some(dialog);
        self.refresh_orders_if_idle(now_us);
    }

    /// Brings the subscriptions to the target dialog: its symbol is subscribed while the dialog
    /// names one, and released once the dialog closes or names another, unless the form or a
    /// position keeps it. Does nothing while not logged in.
    pub fn sync_dialog_market(&mut self) {
        if !matches!(self.conn, Conn::Active(_)) {
            return;
        }
        let wanted = self.target_dialog.as_ref().and_then(TargetDialog::symbol);
        if self.subs.dialog() == wanted {
            return;
        }
        let wanted = wanted.map(str::to_string);
        tracing::info!("gui.app: market.dialog sym={}", wanted.as_deref().unwrap_or("-"));
        self.subs.set_dialog(wanted);
        let diff = self.subs.plan();
        self.send_subscriptions(&diff);
    }

    /// Sends the target dialog's change of `kind` at `now_us`, unless its button is off; the dialog
    /// waits for the answer, or says why the change was not sent.
    pub(crate) fn send_target_change(&mut self, kind: ChangeKind, now_us: u64) {
        let served = self.positions.targets_served();
        let Some(req) = self
            .target_dialog
            .as_ref()
            .filter(|d| d.blocked(kind, served).is_none())
            .and_then(|d| d.request(kind))
        else {
            return;
        };
        let action = match req.action {
            TargetAction::Set { side, amount_minor } => format!("set side={side:?} amount_minor={amount_minor}"),
            TargetAction::Clear => "clear".to_string(),
        };
        let result = match self.session() {
            Some(session) => session.submit_target(req.clone()),
            None => Err(ClientError::Closed),
        };
        match result {
            Ok(id) => {
                tracing::info!(
                    "gui.app: target.sent request_id={id} sym={} {action} base_rev={} note_bytes={}",
                    req.symbol,
                    req.base_rev,
                    req.note.len()
                );
                self.target_changes.insert(id);
                if let Some(d) = self.target_dialog.as_mut() {
                    d.on_sent(id, kind, now_us);
                }
            }
            Err(e) => {
                tracing::warn!("gui.app: target.not_sent sym={} {action} err=\"{e}\"", req.symbol);
                if let Some(d) = self.target_dialog.as_mut() {
                    d.on_not_sent(e);
                }
            }
        }
    }

    /// Takes the answer to the target change `request_id`. The row it carries (the target after
    /// the change, or the current one of a conflict) becomes the symbol's row of the positions and
    /// plan tabs, also when the dialog no longer waits for it; the dialog that waits closes or says
    /// why not.
    fn on_target_answer(&mut self, request_id: u32, result: Result<QueryResult, ClientError>) {
        match &result {
            Ok(r) => {
                let row = r.targets.first();
                let rev = row.map_or(0, |t| t.rev);
                if r.status == 0 {
                    tracing::info!("gui.app: target.answer request_id={request_id} status=0 rev={rev}");
                } else {
                    tracing::warn!(
                        "gui.app: target.answer request_id={request_id} status={} rev={rev}",
                        r.status
                    );
                }
                let current = r.status == 0 || r.status == RejectCode::TargetConflict.as_u16();
                if let Some(row) = row.filter(|_| current) {
                    if self.positions.on_target_row(row.clone()) {
                        self.replan_subscriptions();
                    }
                }
            }
            Err(e) => tracing::warn!("gui.app: target.answer.failed request_id={request_id} err=\"{e}\""),
        }
        let Some(symbol) = self
            .target_dialog
            .as_ref()
            .filter(|d| d.pending() == Some(request_id))
            .map(|d| d.symbol().unwrap_or_default().to_string())
        else {
            return;
        };
        let others = self.positions.active_targets_except(Market::CnA, &symbol);
        if self.target_dialog.as_mut().is_some_and(|d| d.on_answer(result, others)) {
            self.target_dialog = None;
        }
    }

    /// A `Reject` of a target change, which carries no request ID: `4004` says the server does
    /// not know target changes; it ends the change the dialog waits for.
    fn on_target_reject(&mut self, code: u16) {
        if code == RejectCode::UnsupportedMessage.as_u16() {
            self.positions.on_targets_unsupported();
        }
        let Some((id, symbol)) = self
            .target_dialog
            .as_ref()
            .and_then(|d| d.pending().map(|id| (id, d.symbol().unwrap_or_default().to_string())))
        else {
            return;
        };
        self.target_changes.remove(&id);
        let others = self.positions.active_targets_except(Market::CnA, &symbol);
        if let Some(d) = self.target_dialog.as_mut() {
            d.on_reject(code, others);
        }
    }

    /// Ends the target dialog's change once it waited [`crate::model::positions::QUERY_TIMEOUT_US`]
    /// for its answer at `now_us`; returns how long until the change in flight times out.
    pub(crate) fn sync_target_dialog(&mut self, now_us: u64) -> Option<Duration> {
        let served = self.positions.targets_served();
        let d = self.target_dialog.as_mut()?;
        let id = d.pending();
        if d.on_tick(now_us, served) {
            tracing::warn!("gui.app: target.timeout request_id={}", id.unwrap_or_default());
        }
        d.expires_in(now_us).map(Duration::from_micros)
    }

    /// Opens the `kind` order window of `symbol` at `now_us` unless one is open, on the side of the
    /// symbol's position ([`TicketKind::side_for`]), and asks for the day's orders again as
    /// [`TradingApp::open_target_dialog`] does.
    pub(crate) fn open_ticket(&mut self, kind: TicketKind, symbol: &str, now_us: u64) {
        if self.ticket.is_some() {
            return;
        }
        let (inputs, _) = self.ticket_inputs(symbol, now_us);
        let ticket = Ticket::open(kind, symbol, inputs);
        tracing::info!(
            "gui.app: ticket.open kind={kind:?} side={:?} sym={symbol}",
            ticket.side()
        );
        self.ticket = Some(ticket);
        self.refresh_orders_if_idle(now_us);
    }

    /// The order window's confirm: closes the window and sends its order as the new order form
    /// does; the order is listed and counts as working at once.
    pub(crate) fn confirm_ticket(&mut self) {
        let Some(req) = self.ticket.as_ref().and_then(Ticket::order) else {
            return;
        };
        self.ticket = None;
        self.send_order(req);
    }

    /// Queries every order the order list asks for, one `Query Order` each.
    fn query_wanted_orders(&mut self) {
        for order_id in self.orders.take_order_queries() {
            let Some(session) = self.session() else {
                return;
            };
            match session.query_order(order_id) {
                Ok(id) => {
                    tracing::info!("gui.app: order.query.sent request_id={id} oid={order_id}");
                    self.order_queries.insert(id);
                }
                Err(e) => tracing::warn!("gui.app: order.query.not_sent oid={order_id} err=\"{e}\""),
            }
        }
    }

    /// Queries the day's orders (the login; the orders tab has no button for it, the 60-s
    /// refresh asks again, [`TradingApp::refresh_orders_if_idle`]).
    pub(crate) fn refresh_orders(&mut self) {
        self.send_orders_query(now_us());
    }

    /// Queries the day's orders at `now_us` unless a `Query Orders` sent less than
    /// [`crate::model::positions::QUERY_TIMEOUT_US`] before is still unanswered (the regular
    /// refresh, opening a target or order window).
    pub(crate) fn refresh_orders_if_idle(&mut self, now_us: u64) {
        if orders_requery_due(self.orders_query.and(self.orders_query_sent_us), now_us) {
            self.send_orders_query(now_us);
        }
    }

    /// Reads the day's reports for the fills on the chart (`Query RepliesSinceSeq(0)`) unless they
    /// were read in this session or a reading is in flight.
    fn read_day_fills(&mut self) {
        if !self.fills.wants_day() {
            return;
        }
        let Some(session) = self.session() else {
            return;
        };
        match session.query(QueryKind::RepliesSinceSeq(0)) {
            Ok(id) => self.fills.on_day_sent(id),
            Err(e) => tracing::warn!("gui.app: fills.query.not_sent err=\"{e}\""),
        }
    }

    /// Takes the fills among the day's reports, the answer to request `request_id`.
    fn on_day_fills(&mut self, request_id: u32, result: Result<QueryResult, ClientError>) {
        match result {
            Ok(r) if r.is_ok() => {
                let taken = self.fills.take_replies(&r.replies);
                tracing::info!(
                    "gui.app: fills.read request_id={request_id} reports={} fills={taken} marks={}",
                    r.replies.len(),
                    self.fills.len()
                );
            }
            Ok(r) => tracing::warn!(
                "gui.app: fills.query.failed request_id={request_id} status={}",
                r.status
            ),
            Err(e) => tracing::warn!("gui.app: fills.query.failed request_id={request_id} err=\"{e}\""),
        }
    }

    /// Sends `Query Orders` at `now_us`; its answer replaces the one a query sent before would bring.
    fn send_orders_query(&mut self, now_us: u64) {
        let Some(session) = self.session() else {
            return;
        };
        match session.query_orders() {
            Ok(id) => {
                self.orders_query = Some(id);
                self.orders_query_sent_us = Some(now_us);
            }
            Err(e) => tracing::warn!("gui.app: orders.query.not_sent err=\"{e}\""),
        }
    }

    /// Sends the new order form. The order is listed at once as a pending row keyed by its
    /// `client_ref`; the server's `OrderStatus` adds the `order_id` and ClOrdID.
    pub fn send_order(&mut self, req: NewOrderRequest) {
        if self.session().is_none() {
            return;
        }
        self.order_feedback = Some(match self.submit_order(&req) {
            Ok(client_ref) => Feedback::Sent {
                label: |t| t.order_queued,
                client_ref,
                order_id: None,
            },
            Err(e) => Feedback::Failed(e),
        });
    }

    /// Sends the new order `req` and lists it at once as a pending row; returns its `client_ref`.
    fn submit_order(&mut self, req: &NewOrderRequest) -> Result<u32, ClientError> {
        let result = match self.session() {
            Some(session) => session.new_order(req.clone()),
            None => Err(ClientError::Closed),
        };
        let lots = if is_cna(req.market, &req.symbol) {
            format!(" lots={}", format_lots(req.qty))
        } else {
            String::new()
        };
        match &result {
            Ok(client_ref) => {
                tracing::info!(
                    "gui.app: order.sent ref={client_ref} market={:?} symbol={} side={:?} type={:?} tif={:?} price={} qty={}{lots}",
                    req.market,
                    req.symbol,
                    req.side,
                    req.ord_type,
                    req.tif,
                    req.price,
                    req.qty
                );
                self.orders.on_order_sent(*client_ref, req, now_us());
            }
            Err(e) => tracing::warn!("gui.app: order.not_sent err=\"{e}\""),
        }
        result
    }

    /// Replaces the A-share order `order_id` with `change` as a cancel and a new order
    /// ([`crate::model::amend`]): sends the cancel now; [`TradingApp::sync_amend`] sends the new
    /// order once the cancel is confirmed. Does nothing while another such replace runs or when the
    /// order cannot be replaced this way.
    pub(crate) fn start_amend(&mut self, order_id: u64, change: ReplaceChange) {
        if self.amend.as_ref().is_some_and(ClientAmend::is_active) {
            return;
        }
        let Some(row) = self.orders.find(order_id) else {
            return;
        };
        let Some(terms) = amend_terms(Some(row), change) else {
            return;
        };
        let client_order_id = row.client_order_id.clone();
        let Some(session) = self.session() else {
            return;
        };
        let now = now_us();
        match session.cancel(order_id) {
            Ok(cancel_ref) => {
                tracing::info!(
                    "gui.app: amend.cancel.sent ref={cancel_ref} oid={order_id} clordid={client_order_id} change={change:?} price={} total={} lots={}",
                    terms.price,
                    terms.total,
                    format_lots(terms.total)
                );
                self.orders.on_request_sent(cancel_ref, order_id, true, now);
                self.amend = Some(ClientAmend::start(order_id, &client_order_id, terms, cancel_ref, now));
                self.replace_feedback = None;
            }
            Err(e) => {
                tracing::warn!("gui.app: amend.cancel.not_sent oid={order_id} err=\"{e}\"");
                self.replace_feedback = Some(Feedback::Failed(e));
            }
        }
    }

    /// The cancel of the running replace was refused, when `concerns` says the message is about it:
    /// the replace ends without a new order.
    fn on_amend_cancel_refused(&mut self, concerns: impl Fn(&ClientAmend) -> bool) {
        let Some(a) = self.amend.as_mut().filter(|a| concerns(a)) else {
            return;
        };
        if a.on_cancel_rejected() {
            tracing::warn!("gui.app: amend.stopped oid={} reason=cancel_rejected", a.order_id);
        }
    }

    /// Moves the running replace on at `now_us` ([`ClientAmend::step`]): sends the new order once the
    /// old one is cancelled, and once the new order has its ClOrdID puts it into the replace and
    /// cancel forms that still name the old order. Returns how long until an unconfirmed cancel ends
    /// the replace.
    pub(crate) fn sync_amend(&mut self, now_us: u64) -> Option<Duration> {
        let step = self.amend.as_mut()?.step(&self.orders, now_us);
        match step {
            AmendStep::Wait => {}
            AmendStep::Send(req) => {
                let result = self.submit_order(&req).map_err(|e| e.to_string());
                if let Some(a) = self.amend.as_mut() {
                    tracing::info!(
                        "gui.app: amend.new oid={} qty={} lots={} price={} sent={}",
                        a.order_id,
                        req.qty,
                        format_lots(req.qty),
                        req.price,
                        result.is_ok()
                    );
                    a.on_sent(result);
                }
            }
            AmendStep::Ended => self.on_amend_ended(),
        }
        self.amend
            .as_ref()
            .and_then(|a| a.timeout_in(now_us))
            .map(Duration::from_micros)
    }

    /// The replace reached its end: logs it, and a new order's ClOrdID takes the old one's place in
    /// the forms that still name the old order.
    fn on_amend_ended(&mut self) {
        let Some(a) = self.amend.as_ref() else {
            return;
        };
        match &a.stage {
            AmendStage::Done { client_order_id, qty } => {
                tracing::info!(
                    "gui.app: amend.done oid={} old={} new={client_order_id} qty={qty} lots={}",
                    a.order_id,
                    a.client_order_id,
                    format_lots(*qty)
                );
                let (old, new) = (a.client_order_id.clone(), client_order_id.clone());
                if self.replace_form.target.trim() == old {
                    self.replace_form.select(&new);
                }
                if self.cancel_form.target.trim() == old {
                    self.cancel_form.select(&new);
                }
            }
            AmendStage::Stopped(why) => tracing::warn!("gui.app: amend.stopped oid={} reason={why:?}", a.order_id),
            AmendStage::Cancelling { .. } | AmendStage::Sending { .. } => {}
        }
    }

    /// Sends a cancel of the order `order_id`.
    pub(crate) fn send_cancel(&mut self, order_id: u64) {
        let Some(session) = self.session() else {
            return;
        };
        let result = session.cancel(order_id);
        self.cancel_feedback = Some(match result {
            Ok(client_ref) => {
                tracing::info!("gui.app: cancel.sent ref={client_ref} oid={order_id}");
                self.orders.on_request_sent(client_ref, order_id, true, now_us());
                Feedback::Sent {
                    label: |t| t.cancel_queued,
                    client_ref,
                    order_id: Some(order_id),
                }
            }
            Err(e) => {
                tracing::warn!("gui.app: cancel.not_sent oid={order_id} err=\"{e}\"");
                Feedback::Failed(e)
            }
        });
    }

    /// Sends a replace of the order `order_id`.
    pub(crate) fn send_replace(&mut self, order_id: u64, change: ReplaceChange) {
        let Some(session) = self.session() else {
            return;
        };
        let result = session.replace(order_id, change);
        let cna = self.orders.find(order_id).is_some_and(|r| is_cna(r.market, &r.symbol));
        let lots = match change {
            ReplaceChange::Qty(q) if cna => format!(" lots={}", format_lots(q)),
            _ => String::new(),
        };
        self.replace_feedback = Some(match result {
            Ok(client_ref) => {
                tracing::info!("gui.app: replace.sent ref={client_ref} oid={order_id} change={change:?}{lots}");
                self.orders.on_request_sent(client_ref, order_id, false, now_us());
                Feedback::Sent {
                    label: |t| t.replace_queued,
                    client_ref,
                    order_id: Some(order_id),
                }
            }
            Err(e) => {
                tracing::warn!("gui.app: replace.not_sent oid={order_id} err=\"{e}\"");
                Feedback::Failed(e)
            }
        });
    }

    /// Compares the order form's A-share symbol with the subscription at `now_us`: switches
    /// once a changed symbol has stayed for the debounce time, and otherwise returns how long
    /// until it should look again. Does nothing while not logged in.
    pub(crate) fn sync_market(&mut self, now_us: u64) -> Option<Duration> {
        if !matches!(self.conn, Conn::Active(_)) {
            return None;
        }
        let wanted = followed_symbol(&self.order_form.symbol, &self.instruments);
        match self.market.plan(wanted.as_deref(), now_us) {
            Plan::Idle => None,
            Plan::Wait(us) => Some(Duration::from_micros(us)),
            Plan::Switch(switch) => {
                self.switch_symbol(switch, now_us);
                None
            }
        }
    }

    /// Makes the new symbol the form's in the shared subscriptions (the old one is unsubscribed
    /// unless a position keeps it), and points the chart at it. A new symbol a position already
    /// subscribed is subscribed again: the gateway answers with its current value, which the price
    /// line waits for.
    fn switch_symbol(&mut self, switch: SymbolSwitch, now_us: u64) {
        self.subs.set_form(switch.subscribe.clone());
        let mut diff = self.subs.plan();
        if let Some(new) = switch
            .subscribe
            .as_ref()
            .filter(|s| self.subs.is_sent(s) && !diff.subscribe.contains(s))
        {
            diff.subscribe.push(new.clone());
        }
        self.send_subscriptions(&diff);
        if let Some(req) = self.chart.follow(switch.subscribe, cna_today(now_us), now_us) {
            self.start_chart_load(req);
        } else {
            self.chart_load = None;
        }
    }

    /// Starts the chart's load that is due at `now_us`: the larger window its viewport reaches
    /// once the viewport stayed unchanged for [`crate::model::chart::WINDOW_DEBOUNCE_US`] (a
    /// running load is cancelled), a retry after a load that did not succeed, or a reload after
    /// a pushed value showed missing bars; otherwise returns how long until one is due. Does
    /// nothing while not logged in; retries and reloads wait while a load runs or the viewport
    /// settles.
    pub(crate) fn sync_chart(&mut self, now_us: u64) -> Option<Duration> {
        if !matches!(self.conn, Conn::Active(_)) {
            return None;
        }
        if let Some(req) = self.chart.extend(now_us) {
            tracing::info!(
                "gui.app: chart.extend {} needed={}",
                load_fields(&req),
                self.chart.needed_days()
            );
            self.start_chart_load(req);
            return None;
        }
        if let Some(wait) = self.chart.extend_in(now_us) {
            return Some(Duration::from_micros(wait));
        }
        if self.chart_load.is_some() {
            return None;
        }
        if let Some(req) = self.chart.due(now_us) {
            tracing::info!(
                "gui.app: chart.retry {} failures={}",
                load_fields(&req),
                self.chart.failures
            );
            self.start_chart_load(req);
            return None;
        }
        self.chart.retry_in(now_us).map(Duration::from_micros)
    }

    /// Starts reading the bars of `req`; a load already running is cancelled. The bars kept of its
    /// days are taken from the bar cache and only the other days are read, one request for the days
    /// before the kept ones and one for those after them; a load whose days are all kept is answered
    /// at once ([`crate::model::bar_cache`]).
    pub(crate) fn start_chart_load(&mut self, req: LoadRequest) {
        self.chart_load = None;
        let (Some(bars_req), Some(days)) = (req.bars_request(), load_days(&req)) else {
            tracing::warn!("gui.app: chart.load.invalid {}", load_fields(&req));
            self.chart.on_loaded(
                &req,
                Err(ClientError::Config(format!("no trading sessions on day {}", req.day))),
                now_us(),
            );
            return;
        };
        let plan = if self.bar_cache.is_on() {
            self.bar_cache.plan(&req.symbol, days.0, days.1)
        } else {
            CachePlan {
                cached: Vec::new(),
                fetch: vec![days],
            }
        };
        let mut parts = Vec::with_capacity(plan.fetch.len());
        for &(first, last) in &plan.fetch {
            // The whole window is read as the chart asks for it.
            let request = if (first, last) == days {
                Some((bars_req.clone(), req.max_pages()))
            } else {
                fetch_request(&req.symbol, first, last)
            };
            let started = match (self.session(), request) {
                (Some(session), Some((r, pages))) => session.load_bars(r, pages, self.waker.clone()),
                (None, _) => Err(ClientError::Closed),
                (Some(_), None) => Err(ClientError::Config(format!(
                    "no trading sessions on days {first}-{last}"
                ))),
            };
            match started {
                Ok(pending) => parts.push(FetchPart::Running(pending)),
                Err(e) => {
                    tracing::warn!("gui.app: chart.load.not_started {} err=\"{e}\"", load_fields(&req));
                    self.chart.on_loaded(&req, Err(e), now_us());
                    return;
                }
            }
        }
        let reads: Vec<String> = plan.fetch.iter().map(|(a, b)| format!("{a}-{b}")).collect();
        tracing::info!(
            "gui.app: chart.load {} cached_bars={} reads=[{}]",
            load_fields(&req),
            plan.cached.len(),
            reads.join(",")
        );
        self.chart_load = Some(ChartFetch {
            req,
            days,
            cached: plan.cached,
            parts,
        });
        // Every day kept: the answer is there already.
        if plan.fetch.is_empty() {
            self.poll_chart();
        }
    }

    /// Takes a finished bar load, if any.
    fn poll_chart(&mut self) {
        let Some(result) = self.chart_load.as_mut().and_then(ChartFetch::poll) else {
            return;
        };
        if let Some(fetch) = self.chart_load.take() {
            self.on_chart_loaded(&fetch.req, fetch.days, result);
        }
    }

    /// Takes the answer `result` of the chart's load `req` over `days`; the bars of a load the chart
    /// took as a success, read to its end, go into the bar cache.
    fn on_chart_loaded(&mut self, req: &LoadRequest, days: (u32, u32), result: Result<BarsCollection, ClientError>) {
        let keep: Option<Vec<BarItem>> = match &result {
            Ok(c) if self.bar_cache.is_on() && c.end == BarsEnd::Complete => Some(c.bars.clone()),
            _ => None,
        };
        if let Ok(c) = &result {
            if c.end == kunlun_client::BarsEnd::PageLimit {
                tracing::warn!(
                    "gui.app: chart.load.page_limit {} pages={} max_pages={}",
                    load_fields(req),
                    c.pages,
                    req.max_pages()
                );
            }
        }
        let page = match &result {
            Ok(c) => Some(format!(
                "bars={} pages={} end={:?} result={} reject={}",
                c.bars.len(),
                c.pages,
                c.end,
                c.result,
                c.reject_code
            )),
            Err(e) => {
                tracing::warn!("gui.app: chart.load.failed {} err=\"{e}\"", load_fields(req));
                None
            }
        };
        let now = now_us();
        let taken = self.chart.on_loaded(req, result, now);
        if let Some(bars) = keep.filter(|_| taken && matches!(self.chart.load, ChartLoad::Ready)) {
            let short = self.chart.exhausted().is_some();
            self.bar_cache
                .store(&req.symbol, days, &bars, short, i64::try_from(now).unwrap_or(i64::MAX));
            let kept = self
                .bar_cache
                .kept(&req.symbol)
                .map_or_else(|| "-".to_string(), |(a, b)| format!("{a}-{b}"));
            tracing::debug!(
                "gui.app: chart.cache sym={} kept={kept} symbols={} bars={}",
                req.symbol,
                self.bar_cache.len(),
                self.bar_cache.bars()
            );
        }
        if let Some(page) = page {
            let available = self
                .chart
                .exhausted()
                .map_or_else(|| "unknown".to_string(), |n| n.to_string());
            tracing::info!(
                "gui.app: chart.loaded {} {page} days_shown={} store_dates={available}",
                load_fields(req),
                self.chart.shown_days().len()
            );
        }
        if let Some(us) = self.chart.retry_in(now) {
            let reason = match &self.chart.load {
                ChartLoad::Failed(f) => format!(" {}", f.log_text()),
                _ => self
                    .chart
                    .exhausted()
                    .map_or_else(String::new, |n| format!(" store_dates={n} recheck")),
            };
            tracing::info!(
                "gui.app: chart.retry.scheduled {} failures={} in_ms={}{reason}",
                load_fields(req),
                self.chart.failures,
                us.div_ceil(1_000)
            );
        }
    }

    /// Starts reading the fill history of the chart's symbol when its marks do not reach back to
    /// the chart's first loaded day ([`FillMarks::history_due`]), one reading at a time; returns
    /// how long until a failed reading may be tried again. Does nothing while not logged in.
    pub(crate) fn sync_fills(&mut self, now_us: u64) -> Option<Duration> {
        if !matches!(self.conn, Conn::Active(_)) || self.fills_load.is_some() {
            return None;
        }
        let wait = self
            .fills
            .history_retry_at()
            .map(|t| Duration::from_micros(t.saturating_sub(now_us)));
        let (Some(symbol), Some(first)) = (self.chart.symbol.clone(), self.chart.bars.first()) else {
            return wait;
        };
        let Some(range) = self.fills.history_due(&symbol, history_start(first.bar_end_us), now_us) else {
            return wait;
        };
        let started = match self.session() {
            Some(session) => session.load_fills(&symbol, range, self.waker.clone()),
            None => Err(ClientError::Closed),
        };
        match started {
            Ok(pending) => {
                tracing::info!("gui.app: fills.load sym={symbol} from_us={} to_us={}", range.0, range.1);
                self.fills.on_history_sent(&symbol, range);
                self.fills_load = Some(pending);
            }
            Err(e) => {
                tracing::warn!("gui.app: fills.load.not_started sym={symbol} err=\"{e}\"");
                self.fills.on_history(&symbol, range, HistoryOutcome::Failed, now_us);
            }
        }
        None
    }

    /// Takes a finished reading of a symbol's fill history, if any.
    fn poll_fills(&mut self) {
        let Some(result) = self.fills_load.as_ref().and_then(PendingFills::poll) else {
            return;
        };
        let Some(pending) = self.fills_load.take() else {
            return;
        };
        let (symbol, range) = (pending.symbol, pending.range);
        let outcome = match result {
            Ok(h) if h.complete() || h.end == kunlun_client::FillsEnd::PageLimit => {
                tracing::info!(
                    "gui.app: fills.read sym={symbol} from_us={} to_us={} fills={} pages={} end={:?}",
                    range.0,
                    range.1,
                    h.items.len(),
                    h.pages,
                    h.end
                );
                HistoryOutcome::Read(h.items)
            }
            Ok(h) if h.not_served() => {
                tracing::info!("gui.app: fills.not_served sym={symbol} hint=\"the server has no fill history; the chart shows the fills of the reports only\"");
                HistoryOutcome::NotServed
            }
            Ok(h) => {
                tracing::warn!(
                    "gui.app: fills.read.failed sym={symbol} result={} reject={}",
                    h.result,
                    h.reject_code
                );
                HistoryOutcome::Failed
            }
            Err(e) => {
                tracing::warn!("gui.app: fills.read.failed sym={symbol} err=\"{e}\"");
                HistoryOutcome::Failed
            }
        };
        let taken = self.fills.on_history(&symbol, range, outcome, now_us());
        tracing::debug!(
            "gui.app: fills.marks sym={symbol} new={taken} total={}",
            self.fills.len()
        );
    }

    /// Starts reading the instrument master when its schedule has a reading due at `now_us`
    /// ([`InstrumentSchedule`]); returns how long until the next one is due. Does nothing while not
    /// logged in.
    pub(crate) fn sync_instruments(&mut self, now_us: u64) -> Option<Duration> {
        if !matches!(self.conn, Conn::Active(_)) {
            return None;
        }
        if self.instrument_schedule.due(now_us) {
            self.start_instrument_load(now_us);
        }
        self.instrument_schedule.next_wake(now_us).map(Duration::from_micros)
    }

    /// Starts a reading of the instrument master at `now_us`; the version held is not read again.
    fn start_instrument_load(&mut self, now_us: u64) {
        let held = self.instruments.held();
        self.instrument_schedule.on_started(now_us);
        let started = match self.session() {
            Some(session) => session.load_instruments(held, self.waker.clone()),
            None => Err(ClientError::Closed),
        };
        match started {
            Ok(pending) => {
                tracing::info!("gui.app: instruments.load held={}", held_text(held));
                self.instrument_load = Some(pending);
            }
            Err(e) => {
                tracing::warn!("gui.app: instruments.load.not_started err=\"{e}\"");
                self.on_instruments_read(Err(e), now_us);
            }
        }
    }

    /// Takes a finished reading of the instrument master, if any.
    fn poll_instruments(&mut self) {
        let Some(result) = self.instrument_load.as_ref().and_then(PendingInstruments::poll) else {
            return;
        };
        self.instrument_load = None;
        self.on_instruments_read(result, now_us());
    }

    /// Takes a reading's `result` at `now_us` into the instrument master and plans the next reading.
    fn on_instruments_read(&mut self, result: Result<InstrumentFetch, ClientError>, now_us: u64) {
        let today = kunlun_client::shanghai_day_number(i64::try_from(now_us).unwrap_or(i64::MAX));
        let read = match &result {
            Ok(f) => {
                let rows = f.set.as_ref().map_or_else(
                    || "unchanged".to_string(),
                    |s| format!("{} end={:?} pages={} restarts={}", s.len(), s.end, s.pages, s.restarts),
                );
                let h = &f.head;
                format!(
                    "result={} reject={} day={} rev={} latest_day={} latest_status={} rows={rows}",
                    h.result, h.reject_code, h.trading_day, h.rev, h.latest_day, h.latest_status
                )
            }
            Err(e) => format!("err=\"{e}\""),
        };
        let before = self.instruments.held();
        let next = self.instruments.apply(result, today);
        self.instrument_schedule.on_finished(next, now_us);
        if self.instruments.held().is_some_and(|held| Some(held) != before) {
            self.save_instruments(now_us);
        }
        match next {
            Next::Stop => tracing::info!("gui.app: instruments.not_served {read}"),
            Next::Done | Next::Retry => {
                tracing::info!(
                    "gui.app: instruments.read {read} held={} today={today} next={next:?}",
                    held_text(self.instruments.held())
                );
            }
        }
    }

    /// The instrument master the book starts with: the codes, names and industries kept in
    /// [`TradingApp::instrument_file`] ([`instrument_store::load`]); none without the file, or
    /// when it cannot be used (the log says why).
    fn saved_instruments(&self) -> InstrumentBook {
        let Some(path) = &self.instrument_file else {
            return InstrumentBook::default();
        };
        match instrument_store::load(path) {
            Ok(Some(loaded)) => {
                let m = &loaded.master;
                tracing::info!(
                    "gui.app: instruments.saved.load rows={} skipped={} day={} rev={} saved_us={} file=\"{}\"",
                    m.len(),
                    loaded.skipped,
                    m.trading_day,
                    m.rev,
                    m.saved_us,
                    path.display()
                );
                let saved_us = m.saved_us;
                InstrumentBook::from_saved(loaded.master.into_set(), saved_us)
            }
            Ok(None) => {
                tracing::info!(
                    "gui.app: instruments.saved.load rows=0 reason=\"no file\" file=\"{}\"",
                    path.display()
                );
                InstrumentBook::default()
            }
            Err(e) => {
                tracing::warn!(
                    "gui.app: instruments.saved.load rows=0 file=\"{}\" err=\"the file {e}\"",
                    path.display()
                );
                InstrumentBook::default()
            }
        }
    }

    /// Keeps the codes, names and industries of the master just read in
    /// [`TradingApp::instrument_file`] for the next run, at `now_us`, on a thread of its own ([`instrument_store::save`]); the log says how
    /// it went.
    fn save_instruments(&self, now_us: u64) {
        let (Some(path), Some(set)) = (self.instrument_file.clone(), self.instruments.set()) else {
            return;
        };
        let master = SavedMaster::of(set, now_us);
        let spawned = std::thread::Builder::new()
            .name("instruments-save".into())
            .spawn(move || {
                let (rows, day, rev) = (master.len(), master.trading_day, master.rev);
                match instrument_store::save(&path, &master) {
                    Ok(()) => tracing::info!(
                        "gui.app: instruments.saved rows={rows} day={day} rev={rev} file=\"{}\"",
                        path.display()
                    ),
                    Err(e) => tracing::warn!(
                        "gui.app: instruments.saved=false rows={rows} day={day} rev={rev} file=\"{}\" err=\"{e}\"",
                        path.display()
                    ),
                }
            });
        if let Err(e) = spawned {
            tracing::warn!("gui.app: instruments.saved=false err=\"the thread did not start: {e}\"");
        }
    }

    /// The market notice of version `rev` of day `day` of the instrument master came at `now_us`:
    /// it is read unless it is the one held.
    fn on_instruments_notice(&mut self, day: u32, rev: u32, now_us: u64) {
        if self.instruments.held() == Some((day, rev)) {
            tracing::debug!("gui.app: instruments.notice day={day} rev={rev} held=true");
            return;
        }
        tracing::info!("gui.app: instruments.notice day={day} rev={rev}");
        self.instrument_schedule.on_notice(now_us);
    }

    /// Reads the instrument master again (a click on the status bar's instrument count).
    pub(crate) fn reload_instruments(&mut self) {
        tracing::info!("gui.app: instruments.reload");
        self.instrument_schedule.reload(now_us());
    }

    /// Points both the replace and the cancel form at the order with this ClOrdID and opens `交易`.
    pub(crate) fn select_order(&mut self, client_order_id: &str) {
        self.replace_form.select(client_order_id);
        self.cancel_form.select(client_order_id);
        self.set_side_tab(SideTab::Trade);
    }

    /// Puts `symbol` into the new order form (a symbol clicked in a table, a task's name);
    /// the subscription and the chart follow it.
    pub(crate) fn pick_symbol(&mut self, symbol: String) {
        self.order_form.set_symbol(symbol);
        self.note_form_written();
    }

    /// Puts `price` into the new order form (a right click on the chart) and opens `交易`.
    pub(crate) fn fill_form_price(&mut self, price: Price) {
        self.order_form.fill_price(price);
        self.set_side_tab(SideTab::Trade);
    }

    /// Puts `price` into the replace form as a new price (a double right click on the chart) and
    /// opens `交易`; the new order form's price goes back to `restore`, what it held before the
    /// double click's first click. The replace form's target stays as it is.
    pub(crate) fn fill_replace_price(&mut self, price: Price, restore: String) {
        self.order_form.price = restore;
        self.replace_form.change = ReplaceKind::Price;
        self.replace_form.value = cna_price(price).to_string();
        self.set_side_tab(SideTab::Trade);
    }

    /// A right click on the chart at `time` (seconds of the window's clock) and screen position
    /// `pos` with the price `price` under the pointer: one click puts it into the new order form,
    /// a double click into the replace form ([`RightClicks`]).
    pub(crate) fn chart_right_click(&mut self, time: f64, pos: (f32, f32), price: Price) {
        match self.right_clicks.on_click(time, pos, &self.order_form.price) {
            RightClick::Single => {
                tracing::info!("gui.app: chart.price_to_form price={}", cna_price(price));
                self.fill_form_price(price);
            }
            RightClick::Double { restore } => {
                tracing::info!("gui.app: chart.price_to_replace price={}", cna_price(price));
                self.fill_replace_price(price, restore);
            }
        }
    }

    /// Picks `side` in the new order form (the side keys) and opens `交易`.
    pub(crate) fn pick_side(&mut self, side: Side) {
        self.order_form.side = side;
        self.set_side_tab(SideTab::Trade);
    }

    /// The side keys: while logged in and no text field takes the keyboard, `L` picks buy and `S`
    /// sell, pressed with no Ctrl, Alt or Command held; the last of the frame counts.
    fn take_side_keys(&mut self, ctx: &egui::Context) {
        if !matches!(self.conn, Conn::Active(_)) || ctx.wants_keyboard_input() {
            return;
        }
        let side = ctx.input(|i| {
            i.events.iter().rev().find_map(|e| match e {
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers: m,
                    ..
                } if !(m.ctrl || m.alt || m.command || m.mac_cmd) => match key {
                    egui::Key::L => Some(Side::Buy),
                    egui::Key::S => Some(Side::Sell),
                    _ => None,
                },
                _ => None,
            })
        });
        if let Some(side) = side {
            tracing::info!("gui.app: side.key side={side:?}");
            self.pick_side(side);
        }
    }

    /// The order forms were filled from outside them: while the tasks tab is open, `交易` gets its
    /// dot; the open tab stays.
    pub(crate) fn note_form_written(&mut self) {
        if self.side_tab == SideTab::Tasks {
            self.trade_hint = true;
        }
    }

    /// Opens tab `tab` of the left panel: `交易` loses its dot, the tasks tab's title its warning
    /// colour, and leaving the tasks tab counts its marks of changed tasks as seen.
    pub(crate) fn set_side_tab(&mut self, tab: SideTab) {
        if self.side_tab == SideTab::Tasks && tab != SideTab::Tasks {
            self.tasks.on_left();
        }
        self.side_tab = tab;
        match tab {
            SideTab::Trade => self.trade_hint = false,
            SideTab::Tasks => self.tasks.on_opened(),
        }
    }

    /// Switches the interface language and saves it as `KUNLUN_GUI_LANG` for the next start where
    /// the settings allow ([`crate::config::EnvStore`]). A language that cannot be saved still
    /// switches; the log says why it was not saved.
    pub(crate) fn set_lang(&mut self, lang: Lang) {
        if self.lang == lang {
            return;
        }
        self.lang = lang;
        match self.cfg.env_store.save(lang) {
            EnvSave::Saved { path, how } => tracing::info!(
                "gui.app: language {} saved=\"{}\" file={how}",
                lang.tag(),
                path.display()
            ),
            EnvSave::Skipped(reason) => {
                tracing::info!("gui.app: language {} saved=false reason=\"{reason}\"", lang.tag())
            }
            EnvSave::Failed { path, error } => tracing::warn!(
                "gui.app: language {} saved=false path=\"{}\" err=\"{error}\"",
                lang.tag(),
                path.display()
            ),
        }
    }

    /// Takes the columns `account`, logged in just now, hides from [`TradingApp::column_file`]
    /// ([`column_store::load`]); every column without the file or without the account in it.
    fn load_columns(&mut self, account: Option<String>) {
        self.columns_account = account;
        let (Some(account), Some(path)) = (&self.columns_account, &self.column_file) else {
            return;
        };
        let loaded = column_store::load(path, account);
        if let Some(problem) = &loaded.problem {
            tracing::warn!(
                "gui.app: columns.load account={account} file=\"{}\" err=\"the file {problem}\"; every column shown",
                path.display()
            );
        }
        if !loaded.unknown.is_empty() {
            tracing::warn!(
                "gui.app: columns.load account={account} unknown=\"{}\"; ignored",
                loaded.unknown.join(",")
            );
        }
        tracing::info!(
            "gui.app: columns.load account={account} hidden=\"{}\" file=\"{}\"",
            loaded.hidden.value(),
            path.display()
        );
        self.hidden_columns = loaded.hidden;
    }

    /// Keeps the columns the tabs hide for the account logged in, after a change in a tab's `设置`
    /// menu, in [`TradingApp::column_file`] ([`column_store::save`]) for its next login. Columns
    /// that cannot be kept still stay hidden until the logout; the log says why they were not kept.
    pub(crate) fn save_columns(&mut self) {
        let value = self.hidden_columns.value();
        let Some(account) = &self.columns_account else {
            tracing::info!("gui.app: columns hidden=\"{value}\" saved=false reason=\"not logged in\"");
            return;
        };
        let Some(path) = &self.column_file else {
            tracing::info!(
                "gui.app: columns account={account} hidden=\"{value}\" saved=false reason=\"no file to keep them in\""
            );
            return;
        };
        match column_store::save(path, account, &self.hidden_columns) {
            Ok(ColumnsSaved::Written) => tracing::info!("gui.app: columns account={account} hidden=\"{value}\" saved=\"{}\"", path.display()),
            Ok(ColumnsSaved::Replaced(reason)) =>
                tracing::warn!("gui.app: columns account={account} hidden=\"{value}\" saved=\"{}\" replaced=\"the file was not a list of columns: {reason}\"", path.display()),
            Err(e) => tracing::warn!("gui.app: columns account={account} hidden=\"{value}\" saved=false path=\"{}\" err=\"{e}\"", path.display()),
        }
    }

    /// The panels of a session, below the status bar: the forms on the left, the tabs at the bottom
    /// and the chart in the rest.
    fn trading_panels(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("forms")
            .resizable(true)
            .default_width(SIDE_PANEL_WIDTH)
            .min_width(300.0)
            .show(ctx, |ui| {
                // The tab bar stays in place while the tab's content scrolls.
                ui::side_tabs::show(self, ui);
                ui.separator();
                match self.side_tab {
                    SideTab::Trade => {
                        egui::ScrollArea::vertical().id_salt("trade").show(ui, |ui| {
                            ui::order_form::show(self, ui);
                            ui.separator();
                            ui::amend_form::show_replace(self, ui);
                            ui.separator();
                            ui::amend_form::show_cancel(self, ui);
                        });
                    }
                    SideTab::Tasks => {
                        egui::ScrollArea::vertical()
                            .id_salt("tasks")
                            .show(ui, |ui| ui::tasks::show(self, ui));
                    }
                }
            });
        // The tabs sit at the bottom, as tall as their top edge was dragged within what leaves the
        // chart its room; the chart fills the rest.
        let room = ctx.available_rect().height();
        let tabs_height = ui::tabs::height_in(self.tabs_height, room);
        let tabs = egui::TopBottomPanel::bottom("tabs")
            .exact_height(tabs_height)
            .show(ctx, |ui| ui::tabs::show(self, ui));
        egui::CentralPanel::default().show(ctx, |ui| ui::chart::show(self, ui));
        // After the chart, so that the edge takes a drag before the contents on either side.
        ui::tabs::resize_edge(self, ctx, tabs.response.rect, tabs_height, room);
    }

    /// The first half of a frame: takes the results of the background work and the connection's
    /// events, starts the check for a newer version (once, unless it is turned off in the settings),
    /// and settles what the keys, screenshots, exports and a running replace ask for. Draws nothing.
    pub fn pump(&mut self, ctx: &egui::Context) {
        self.poll_login();
        self.poll_chart();
        self.poll_instruments();
        self.poll_fills();
        self.drain_events();
        if !self.update_started {
            self.update_started = true;
            if self.cfg.update_check {
                self.start_update_check(true);
            }
        }
        self.poll_update();
        self.poll_install(ctx);
        self.take_side_keys(ctx);
        // A step is kept once its field is left, not at every key.
        if !ctx.wants_keyboard_input() {
            self.keep_price_steps();
        }
        // The window's pixels asked for in the last frame become the screenshot.
        ui::screenshot::begin_frame(self, ctx);
        // An export drawn on its thread is copied, or its file noted.
        ui::export::begin_frame(self, ctx);
        // A cancel confirmed or refused in the events moves the replace on before the forms draw.
        if let Some(wait) = self.sync_amend(now_us()) {
            ctx.request_repaint_after(wait);
        }
        if self.title_lang != self.lang {
            self.title_lang = self.lang;
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(self.t().app_title.to_string()));
        }
    }

    /// Called before the panels of the body are drawn: the chart says where it is drawn in this
    /// frame, if it is.
    pub fn begin_body(&mut self) {
        self.screenshots.chart_rect = None;
    }

    /// The second half of a frame, after every panel was drawn: confirms an update that started
    /// this version, asks for the repaints the schedules need, then lets a screenshot picked be
    /// taken.
    pub fn settle(&mut self, ctx: &egui::Context) {
        // An update that started this version is confirmed once a whole frame was drawn.
        if self.update_confirm.is_some() {
            if ctx.cumulative_frame_nr() == 0 {
                ctx.request_repaint();
            } else {
                self.confirm_update();
            }
        }

        // A "cancel sent" mark expires without any event; repaint once when it does.
        let now = now_us();
        if let Some(remaining) = self.orders.cancel_mark_remaining(now, CANCEL_GRACE_US) {
            ctx.request_repaint_after(Duration::from_micros(remaining));
        }
        // The symbol typed this frame is followed once it settles, which no event announces.
        if let Some(wait) = self.sync_market(now) {
            ctx.request_repaint_after(wait);
        }
        // The chart's next load starts on time; its countdown changes every second.
        if let Some(wait) = self.sync_chart(now) {
            ctx.request_repaint_after(wait.min(Duration::from_secs(1)));
        }
        // The positions tab's queries go out on time; its prices and working orders change
        // without an event when they turn stale or stop counting.
        if let Some(wait) = self.sync_positions(now) {
            ctx.request_repaint_after(wait);
        }
        // The instrument master is read on its schedule, which no event announces.
        if let Some(wait) = self.sync_instruments(now) {
            ctx.request_repaint_after(wait);
        }
        // The chart's fill history is read as far back as its bars; a failed reading is tried
        // again after a while, which no event announces.
        if let Some(wait) = self.sync_fills(now) {
            ctx.request_repaint_after(wait);
        }
        // A target change unanswered in time ends without an event.
        if let Some(wait) = self.sync_target_dialog(now) {
            ctx.request_repaint_after(wait);
        }
        // A download's progress moves without an event.
        if self.updater.busy() {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        // The countdown of the pause after a certificate failure changes every second.
        if let Some(left) = self.login.cooldown_until_us.checked_sub(now).filter(|left| *left > 0) {
            ctx.request_repaint_after(Duration::from_micros(left % 1_000_000 + 1_000));
        }
        // A screenshot picked is taken of a frame drawn once the menu closed.
        ui::screenshot::end_frame(self, ctx);
    }

    /// Whether the host's tab is the one selected; the host then draws its content below the bar.
    pub fn host_tab_selected(&self) -> bool {
        self.tab == Tab::Host && self.host_tab.is_some()
    }

    /// Selects the host's tab, when a host set one.
    pub fn select_host_tab(&mut self) {
        if self.host_tab.is_some() {
            self.tab = Tab::Host;
        }
    }

    /// Whether the connection is up, which decides between the login block and the trading panels.
    pub fn is_logged_in(&self) -> bool {
        matches!(self.conn, Conn::Active(_))
    }

    /// The symbol the chart shows, if it shows one.
    pub fn chart_symbol(&self) -> Option<&str> {
        self.chart.symbol.as_deref()
    }

    /// The time axis of the chart as it stands: where a time falls among the days shown, which a
    /// host uses to tell whether a drawing lies within the history the chart holds.
    pub fn chart_axis(&self) -> crate::model::chart::DaysAxis {
        self.chart.axis()
    }

    /// The language of the interface.
    pub fn lang(&self) -> Lang {
        self.lang
    }

    /// One frame: take results and events, then draw every panel.
    pub(crate) fn frame(&mut self, ctx: &egui::Context) {
        self.pump(ctx);

        egui::TopBottomPanel::top("status").show(ctx, |ui| ui::status_bar::show(self, ui));
        // The banners of the announcements in effect, under the status bar.
        ui::announce_banner::show(self, ctx);
        // The chart says where it is drawn in this frame, if it is.
        self.begin_body();
        if matches!(self.conn, Conn::Active(_)) {
            self.trading_panels(ctx);
        } else {
            // Logged out or logging in: the login block alone, in the middle of the window.
            egui::CentralPanel::default().show(ctx, |ui| ui::login::screen(self, ui));
        }
        ui::reports::detail_window(self, ctx);
        ui::about::window(self, ctx);
        ui::install::dialog(self, ctx);
        ui::target_dialog::window(self, ctx);
        ui::trade_ticket::window(self, ctx);
        ui::instrument_finder::window(self, ctx);
        // The target dialog opened, closed or changed its symbol in this frame or in the events.
        self.sync_dialog_market();

        self.settle(ctx);
    }
}

impl eframe::App for TradingApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.frame(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.keep_price_steps();
        if let Conn::Active(session) = std::mem::replace(&mut self.conn, Conn::Idle) {
            tracing::info!("gui.app: exit.closing_session");
            session.close_now();
        }
        tracing::info!("gui.app: exit");
    }
}

#[cfg(test)]
mod tests;
