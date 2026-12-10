//! What the program knows and keeps of the account it is logged in to: the account's snapshot,
//! the orders' marks, the watch list, the bars of the symbols it looks at, and the message feed.
//!
//! Each frame [`ChanState::observe`] takes the trading App's models, and [`ChanState::feed`] keeps
//! the market data of the attention list. Another account logging in starts everything again,
//! with the working folder of that account.

pub mod advice;
pub mod bullbear;
pub mod clock;
pub mod decision;
pub mod drawing_prompt;
pub mod drawing_tools;
pub mod drawings;
pub mod drawings_file;
pub mod events;
pub mod executor;
pub mod explain;
pub mod feed;
pub mod fixer;
pub mod journal;
pub mod layers;
pub mod messages;
pub mod origins;
pub mod pause;
pub mod prompt;
pub mod schedule;
pub mod scope;
pub mod settlement;
pub mod signals;
pub mod tags;
pub mod toolreq;
pub mod trades;
pub mod triggers;
pub mod turns;
pub mod view;
pub mod watchlist;

use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use kunlun_client::{ConnState, EventWaker, Lang};
use kunlun_trading_app::app::TradingApp;
use kunlun_trading_app::model::notices::NoticeKind;
use kunlun_trading_app::model::positions::shanghai_day;
use kunlun_trading_app::model::subscriptions::MARKET_SUB_LIMIT;

use self::drawings::DrawingStore;
use self::events::{Differ, OrderEvent};
use self::explain::scene::SceneStore;
use self::feed::{in_requests, in_session, plan_extras, room, BarFeed, FeedWant, RESERVE};
use self::messages::{describe, Message, MessageLog, Speaker};
use self::origins::Origins;
use self::pause::Pause;
use self::settlement::{DaySettlement, ParamsView};
use self::tags::PlayerBook;
use self::trades::Trades;
use self::turns::Turns;
use self::view::AccountView;
use self::watchlist::{AttentionItem, WatchError, Watchlist};
use crate::character::params::Params;
use crate::config::{debug_enabled, ChanConfig};
use crate::i18n::ZH;
use crate::sound::SoundEvent;
use crate::workspace::{WorkFile, Workspace};

/// The least time between two writes of the working folder's files, in microseconds.
pub const SAVE_GAP_US: u64 = 2_000_000;
/// How long after the login an account without orders counts as loaded, in microseconds.
pub const ORDERS_WAIT_US: u64 = 3_000_000;

/// How an announcement is told apart from the others: its number, the day of a daily one, its
/// revision and whether it ended.
type AnnouncementKey = (u64, Option<String>, u32, bool);

/// What reading a file of the working folder came to.
enum Loaded<T> {
    /// The file's content
    Value(T),
    /// There is no file
    Missing,
    /// The file is there but could not be used; a copy of it was kept
    Bad,
}

/// The order events kept for the round driver when it does not take them.
const EVENTS_KEPT: usize = 500;

/// The numbers of the last look at the subscriptions: what the trading App holds, what the program
/// holds, the room, the symbols polled alone.
type Budget = (usize, usize, usize, usize);

/// Everything the program keeps of the account.
pub struct ChanState {
    /// The settings next to the executable
    pub config: ChanConfig,
    /// The working folder of the account; `None` while logged out or when it cannot be opened
    pub workspace: Option<Workspace>,
    /// The watch list
    pub watchlist: Watchlist,
    /// Who sent each order
    pub origins: Origins,
    /// What changed in the orders
    pub differ: Differ,
    /// The bars of the attention list
    pub feed: BarFeed,
    /// The symbols the program subscribed to beside the trading App's own
    pub mine: BTreeSet<String>,
    /// The message feed
    pub messages: MessageLog,
    /// The account at the last look
    pub view: Option<AccountView>,
    /// The text typed in the field that adds a symbol to the watch list
    pub add_input: String,
    /// Why the last addition by hand failed
    pub add_error: Option<WatchError>,
    /// Whether symbols beyond the trading App's own are subscribed; off, they are only polled
    pub push_extras: bool,
    /// The character's parameters
    pub params: Params,
    /// What she decided and the lots she holds
    pub trades: Trades,
    /// The drawings of the chart
    pub drawings: DrawingStore,
    /// The explanations of chat replies that were kept
    pub explains: SceneStore,
    /// The pause switch
    pub pause: Pause,
    /// The player's open buys, the tags of today and what she wrote
    pub player: PlayerBook,
    /// The settlement of the day, once made
    pub settlement: Option<DaySettlement>,
    /// Her parameters when the program first saw the day, with the day
    pub day_params: (u32, ParamsView),
    /// The day last settled, or looked at for a settlement
    pub settled_day: u32,
    /// The day and the number of watch-list hits she made on it
    pub watch_hits: (u32, u32),
    /// The sounds that were asked for since the window last took them
    pub sounds: Vec<SoundEvent>,
    /// The day's rounds and what they are doing
    pub turns: Turns,
    /// What happened to the orders since the round driver last took them
    pub events: Vec<OrderEvent>,
    /// Symbols off the attention list whose bars are read for the model's tools
    pub temp_symbols: Vec<String>,
    exe_dir: Option<PathBuf>,
    account: Option<String>,
    login_seen_us: u64,
    orders_ready: bool,
    query_seen: bool,
    last_saved_us: u64,
    last_pruned_day: u32,
    announcements_seen: HashSet<AnnouncementKey>,
    last_conn: Option<ConnState>,
    last_budget: Option<Budget>,
}

impl ChanState {
    /// The state of a program started from `exe_dir`; failed bar reads are tried again after at most
    /// `retry_us` microseconds, and `waker` repaints the window when a read ends.
    pub fn new(exe_dir: Option<PathBuf>, waker: EventWaker, retry_us: u64) -> Self {
        let (mut config, notes) = ChanConfig::load(exe_dir.as_deref());
        config.debug = debug_enabled(std::env::var(crate::config::DEBUG_ENV).ok().as_deref());
        for note in notes {
            tracing::warn!("chan.{note}");
        }
        ChanState {
            config,
            workspace: None,
            watchlist: Watchlist::default(),
            origins: Origins::default(),
            differ: Differ::default(),
            feed: BarFeed::new(waker, retry_us),
            mine: BTreeSet::new(),
            messages: MessageLog::default(),
            view: None,
            add_input: String::new(),
            add_error: None,
            push_extras: true,
            params: Params::default(),
            trades: Trades::default(),
            drawings: DrawingStore::default(),
            explains: SceneStore::default(),
            pause: Pause::default(),
            player: PlayerBook::default(),
            settlement: None,
            day_params: (0, ParamsView::default()),
            settled_day: 0,
            watch_hits: (0, 0),
            sounds: Vec::new(),
            turns: Turns::default(),
            events: Vec::new(),
            temp_symbols: Vec::new(),
            exe_dir,
            account: None,
            login_seen_us: 0,
            orders_ready: false,
            query_seen: false,
            last_saved_us: 0,
            last_pruned_day: 0,
            announcements_seen: HashSet::new(),
            last_conn: None,
            last_budget: None,
        }
    }

    /// The folder of the executable the settings are kept next to.
    pub fn exe_dir(&self) -> Option<&std::path::Path> {
        self.exe_dir.as_deref()
    }

    /// The account the state is for.
    pub fn account(&self) -> Option<&str> {
        self.account.as_deref()
    }

    /// What the player wrote about themselves for her to keep (`USER.md`); empty when there is
    /// nothing.
    pub fn user_md(&self) -> String {
        self.workspace
            .as_ref()
            .and_then(|w| w.read(WorkFile::UserMd).ok().flatten())
            .unwrap_or_default()
    }

    /// The style rules the player wrote for her explanations (`EXPLAIN.md` in the persona folder);
    /// empty when there is no such file.
    pub fn explain_md(&self) -> String {
        self.workspace
            .as_ref()
            .and_then(|w| w.read(WorkFile::ExplainMd).ok().flatten())
            .unwrap_or_default()
    }

    /// Whether the orders of the day were taken, so that what appears after is new.
    pub fn orders_ready(&self) -> bool {
        self.orders_ready
    }

    /// Starts everything again for `account` (`None`: logged out): what the last account left in
    /// memory goes, and the working folder of the new one is read. What the last account changed
    /// and did not write yet is written first.
    fn switch_account(&mut self, account: Option<String>, now_us: u64) {
        self.flush(now_us);
        self.watchlist.clear();
        self.origins.clear();
        self.differ.reset();
        self.feed.clear();
        self.mine.clear();
        self.messages.clear();
        self.params = Params::default();
        self.trades = Trades::default();
        self.player = PlayerBook::default();
        self.settlement = None;
        self.day_params = (0, ParamsView::default());
        self.settled_day = 0;
        self.watch_hits = (0, 0);
        self.turns = Turns::default();
        self.events.clear();
        self.temp_symbols.clear();
        self.view = None;
        self.workspace = None;
        self.orders_ready = false;
        self.query_seen = false;
        self.last_pruned_day = 0;
        self.announcements_seen.clear();
        self.last_conn = None;
        self.last_budget = None;
        self.login_seen_us = now_us;
        self.account = account;
        self.drawings.reset(self.account.is_some());
        self.explains = SceneStore::default();
        let Some(account) = &self.account else {
            return;
        };
        let root = self.config.root(self.exe_dir.as_deref());
        match Workspace::open(&root, account) {
            Ok(ws) => {
                tracing::info!("chan.state: workspace.open dir=\"{}\"", ws.dir().display());
                self.load_files(&ws);
                self.workspace = Some(ws);
            }
            Err(e) => {
                tracing::warn!("chan.state: workspace.failed root=\"{}\" err=\"{e}\"", root.display());
                self.messages
                    .push(Message::new(now_us, Speaker::System, ZH.workspace_failed));
            }
        }
    }

    /// Reads the files of the working folder that the state keeps. A file that cannot be read
    /// stays beside the new one as `<name>.bad`, and the state starts from its defaults.
    fn load_files(&mut self, ws: &Workspace) {
        if let Some(list) = Self::load_one(ws, WorkFile::Watchlist, "watchlist", Watchlist::from_json) {
            self.watchlist = list;
        }
        if let Some(origins) = Self::load_one(ws, WorkFile::Origins, "origins", Origins::from_json) {
            self.origins = origins;
        }
        if let Some(params) = Self::load_one(ws, WorkFile::State, "state", Params::from_json) {
            self.params = params;
        }
        if let Some(trades) = Self::load_one(ws, WorkFile::Trades, "trades", Trades::from_json) {
            self.trades = trades;
        }
        if let Some(player) = Self::load_one(ws, WorkFile::Player, "player", PlayerBook::from_json) {
            self.player = player;
        }
        match Self::load_checked(ws, WorkFile::Drawings, "drawings", DrawingStore::from_json) {
            Loaded::Value(store) => self.drawings.restore(store),
            Loaded::Bad => self
                .messages
                .push(Message::new(self.login_seen_us, Speaker::System, ZH.drawings_file_bad)),
            Loaded::Missing => {}
        }
        self.explains = SceneStore::load(ws);
    }

    /// The value of `file` read by `parse`; `None` when there is no file or it is not readable,
    /// in which case an unparsable file is copied to `<name>.bad` and the reason is logged.
    fn load_one<T>(ws: &Workspace, file: WorkFile, what: &str, parse: fn(&str) -> Result<T, String>) -> Option<T> {
        match Self::load_checked(ws, file, what, parse) {
            Loaded::Value(value) => Some(value),
            Loaded::Missing | Loaded::Bad => None,
        }
    }

    /// Like [`load_one`](Self::load_one), but says whether a file that is there could not be used.
    fn load_checked<T>(ws: &Workspace, file: WorkFile, what: &str, parse: fn(&str) -> Result<T, String>) -> Loaded<T> {
        match ws.read(file) {
            Ok(Some(text)) => match parse(&text) {
                Ok(value) => Loaded::Value(value),
                Err(e) => {
                    let kept = match ws.keep_bad(file) {
                        Ok(bad) => format!("kept=\"{}\"", bad.display()),
                        Err(k) => format!("keep.failed=\"{k}\""),
                    };
                    tracing::warn!("chan.state: {what}.invalid err=\"{e}\" {kept}");
                    Loaded::Bad
                }
            },
            Ok(None) => Loaded::Missing,
            Err(e) => {
                tracing::warn!("chan.state: {what}.unreadable err=\"{e}\"");
                Loaded::Bad
            }
        }
    }

    /// Takes the trading App's models at `now_us`: the account's snapshot, what changed in its
    /// orders, the announcements and the connection's state, and writes the files that changed.
    pub fn observe(&mut self, app: &TradingApp, now_us: u64) {
        let account = app.session().and_then(|s| s.account()).map(|a| a.to_string());
        if account != self.account {
            self.switch_account(account, now_us);
        }
        let Some(session) = app.session() else {
            return;
        };
        let tz = app.cfg.tz.as_str();
        let state = session.state();
        match (self.last_conn, state) {
            (Some(ConnState::LoggedIn), ConnState::Reconnecting | ConnState::Closed) => {
                self.messages
                    .push(Message::new(now_us, Speaker::System, ZH.msg_link_lost));
            }
            (Some(ConnState::Reconnecting), ConnState::LoggedIn) => {
                self.messages
                    .push(Message::new(now_us, Speaker::System, ZH.msg_link_back));
            }
            _ => {}
        }
        self.last_conn = Some(state);

        let day = shanghai_day(now_us).unwrap_or_default();
        let ids: Vec<_> = app
            .orders
            .rows(true)
            .iter()
            .map(|o| (o.order_id, o.client_ref))
            .collect();
        self.origins.resolve(ids, day);
        if day != self.last_pruned_day {
            self.origins.prune(day);
            self.last_pruned_day = day;
        }
        let view = AccountView::of(app, &self.origins, now_us);
        if self.orders_loaded(app, now_us, !view.orders.is_empty()) {
            for event in self.differ.step(&view.orders) {
                for m in describe(&event, tz) {
                    self.messages.push(m);
                }
                self.events.push(event);
            }
            if self.events.len() > EVENTS_KEPT {
                let extra = self.events.len() - EVENTS_KEPT;
                self.events.drain(..extra);
            }
        }
        if view.day != 0 && view.day != self.day_params.0 {
            self.day_params = (view.day, ParamsView::of(&self.params));
            self.player.on_day(view.day);
        }
        self.view = Some(view);
        self.take_announcements(app);
        self.save(now_us);
    }

    /// Whether the day's orders were taken since the login. The trading App asks for them as it
    /// logs in; once that query was seen in flight and is answered they are there, and an account
    /// whose query was never seen counts as loaded when it has orders, or after [`ORDERS_WAIT_US`].
    fn orders_loaded(&mut self, app: &TradingApp, now_us: u64, has_orders: bool) -> bool {
        if self.orders_ready {
            return true;
        }
        let in_flight = app.orders_query.is_some();
        self.query_seen |= in_flight;
        let waited = now_us.saturating_sub(self.login_seen_us) >= ORDERS_WAIT_US;
        if !in_flight && (self.query_seen || has_orders || waited) {
            self.orders_ready = true;
        }
        self.orders_ready
    }

    /// Tells the announcements that are new in the notifications.
    fn take_announcements(&mut self, app: &TradingApp) {
        let mut fresh = Vec::new();
        for notice in app.notices.newest_first() {
            let NoticeKind::Announcement(a) = &notice.kind else {
                continue;
            };
            let (id, occ) = a.key();
            if self.announcements_seen.insert((id, occ, a.rev, a.is_ended())) {
                let word = if a.is_ended() {
                    ZH.msg_announcement_ended
                } else {
                    ZH.msg_announcement
                };
                fresh.push(Message::new(
                    notice.ts_us,
                    Speaker::Announcement,
                    format!("{word}：{}", a.text(Lang::ZhCn)),
                ));
            }
        }
        if !fresh.is_empty() {
            self.sounds.push(SoundEvent::Notice);
        }
        for m in fresh.into_iter().rev() {
            self.messages.push(m);
        }
    }

    /// Whether any file the state keeps has changes that are not written yet.
    fn any_dirty(&self) -> bool {
        self.watchlist.is_dirty()
            || self.origins.is_dirty()
            || self.params.is_dirty()
            || self.trades.is_dirty()
            || self.player.is_dirty()
            || self.drawings.is_dirty()
            || self.explains.is_dirty()
    }

    /// Writes the files that changed, at most once in [`SAVE_GAP_US`].
    fn save(&mut self, now_us: u64) {
        if now_us < self.last_saved_us + SAVE_GAP_US {
            return;
        }
        self.write_dirty(now_us);
    }

    /// Writes the files that changed now, whatever the time since the last write. Called where the
    /// state ends or is replaced (closing the program, logout, another account), so that no change
    /// waits for the next [`save`](Self::save).
    pub fn flush(&mut self, now_us: u64) {
        self.write_dirty(now_us);
    }

    /// Writes every changed file to the working folder and notes `now_us` as the time of the write;
    /// a file whose write fails stays changed and is tried again by the next write.
    fn write_dirty(&mut self, now_us: u64) {
        let Some(ws) = &self.workspace else {
            return;
        };
        if !self.any_dirty() {
            return;
        }
        self.last_saved_us = now_us;
        if self.watchlist.is_dirty() {
            match ws.write(WorkFile::Watchlist, &self.watchlist.to_json()) {
                Ok(()) => self.watchlist.mark_saved(),
                Err(e) => tracing::warn!("chan.state: watchlist.save.failed err=\"{e}\""),
            }
        }
        if self.origins.is_dirty() {
            match ws.write(WorkFile::Origins, &self.origins.to_json()) {
                Ok(()) => self.origins.mark_saved(),
                Err(e) => tracing::warn!("chan.state: origins.save.failed err=\"{e}\""),
            }
        }
        if self.params.is_dirty() {
            match ws.write(WorkFile::State, &self.params.to_json()) {
                Ok(()) => self.params.mark_saved(),
                Err(e) => tracing::warn!("chan.state: state.save.failed err=\"{e}\""),
            }
        }
        if self.trades.is_dirty() {
            match ws.write(WorkFile::Trades, &self.trades.to_json()) {
                Ok(()) => self.trades.mark_saved(),
                Err(e) => tracing::warn!("chan.state: trades.save.failed err=\"{e}\""),
            }
        }
        if self.player.is_dirty() {
            match ws.write(WorkFile::Player, &self.player.to_json()) {
                Ok(()) => self.player.mark_saved(),
                Err(e) => tracing::warn!("chan.state: player.save.failed err=\"{e}\""),
            }
        }
        if self.drawings.is_dirty() {
            Self::back_up_drawings(ws, now_us);
            match ws.write(WorkFile::Drawings, &self.drawings.to_json()) {
                Ok(()) => self.drawings.mark_saved(),
                Err(e) => tracing::warn!("chan.state: drawings.save.failed err=\"{e}\""),
            }
        }
        if self.explains.is_dirty() {
            self.explains.write(ws);
        }
    }

    /// Keeps the drawings file as it is before the first write of a Shanghai day as
    /// `drawings.prev.json`, replacing the copy of an earlier day. A file that cannot be read back
    /// is not kept, so that a damaged file never replaces a good copy.
    fn back_up_drawings(ws: &Workspace, now_us: u64) {
        let today = shanghai_day(now_us);
        if today.is_none() || ws.modified_us(WorkFile::DrawingsPrev).and_then(shanghai_day) == today {
            return;
        }
        let Ok(Some(text)) = ws.read(WorkFile::Drawings) else {
            return;
        };
        if DrawingStore::from_json(&text).is_err() {
            return;
        }
        if let Err(e) = ws.write(WorkFile::DrawingsPrev, &text) {
            tracing::warn!("chan.state: drawings.backup.failed err=\"{e}\"");
        }
    }

    /// The attention list of the last look: the watch list, then the holdings it does not name.
    pub fn attention(&self) -> Vec<AttentionItem> {
        let holdings = self.view.as_ref().map_or(&[][..], |v| v.holdings.as_slice());
        self.watchlist.attention(holdings)
    }

    /// Keeps the market data of the attention list at `now_us`: the program's subscriptions inside
    /// the room the trading App leaves, and the bars of every symbol by polling. Returns how long
    /// until it has something to do without an event.
    pub fn feed(&mut self, app: &TradingApp, now_us: u64) -> Option<Duration> {
        let session = app.session()?;
        let view = self.view.as_ref()?;
        self.feed.poll(now_us);
        if session.state() != ConnState::LoggedIn {
            return None;
        }
        let attention = self.attention();
        let symbols: Vec<String> = attention.iter().map(|a| a.symbol.clone()).collect();
        let app_sent = app.subs.sent().clone();
        // What the trading App now holds is held once for both: it leaves the program's set without
        // being unsubscribed.
        self.mine.retain(|s| !app_sent.contains(s));
        let plan = if self.push_extras {
            plan_extras(&symbols, &app_sent, &self.mine, MARKET_SUB_LIMIT, RESERVE)
        } else {
            plan_extras(&symbols, &app_sent, &self.mine, MARKET_SUB_LIMIT, MARKET_SUB_LIMIT)
        };
        for chunk in in_requests(&plan.unsubscribe) {
            if let Err(e) = session.unsubscribe_symbols(chunk) {
                tracing::warn!("chan.feed: unsubscribe.failed err=\"{e}\"");
            }
        }
        for chunk in in_requests(&plan.subscribe) {
            if let Err(e) = session.subscribe_symbols(chunk) {
                tracing::warn!("chan.feed: subscribe.failed err=\"{e}\"");
            }
        }
        let budget = (
            app_sent.len(),
            plan.keep.len(),
            room(MARKET_SUB_LIMIT, app_sent.len(), RESERVE),
            plan.polled_only.len(),
        );
        if self.last_budget != Some(budget) {
            self.last_budget = Some(budget);
            tracing::info!(
                "chan.feed: budget app_sent={} mine={} room={} polled={}",
                budget.0,
                budget.1,
                budget.2,
                budget.3
            );
        }
        self.mine = plan.keep;
        let mut wants: Vec<FeedWant> = attention
            .iter()
            .map(|a| FeedWant {
                symbol: a.symbol.clone(),
                held: view.holding(&a.symbol).is_some(),
                hot: false,
            })
            .collect();
        for symbol in &self.temp_symbols {
            if !wants.iter().any(|w| &w.symbol == symbol) {
                wants.push(FeedWant {
                    symbol: symbol.clone(),
                    held: false,
                    hot: false,
                });
            }
        }
        let open = view.trading_day && in_session(now_us);
        self.feed.sync(Some(session), &wants, &app.chart_view, open, now_us);
        self.feed.next_wake(now_us)
    }

    /// Counts a symbol of the watch list that paid off on `day`.
    pub fn note_watch_hit(&mut self, day: u32) {
        if self.watch_hits.0 != day {
            self.watch_hits = (day, 0);
        }
        self.watch_hits.1 += 1;
    }

    /// Flips the pause switch at `now_us` and tells it in the feed; with the setting on, pausing also
    /// asks for her open orders to be cancelled.
    pub fn toggle_pause(&mut self, now_us: u64) {
        let paused = self.pause.toggle(now_us);
        self.sounds.push(SoundEvent::Pause);
        let text = if paused { ZH.msg_paused } else { ZH.msg_resumed };
        self.messages.push(Message::new(now_us, Speaker::System, text));
        if paused && self.config.pause.cancel_orders {
            self.turns.cancel_hers_pending = true;
        }
        tracing::info!("chan.state: pause paused={paused}");
    }

    /// Takes the working folder's root as typed in the settings: an empty text is the folder of
    /// the executable. It is kept next to the executable and used from the next login.
    pub fn set_workspace_root(&mut self, text: &str) -> Result<(), String> {
        let text = text.trim();
        let before = self.config.clone();
        self.config.workspace_root = (!text.is_empty()).then(|| PathBuf::from(text));
        match self.config.save(self.exe_dir.as_deref()) {
            Ok(()) => Ok(()),
            Err(e) => {
                self.config = before;
                Err(e.to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> ChanState {
        ChanState::new(None, std::sync::Arc::new(|| {}), 0)
    }

    #[test]
    fn a_file_that_cannot_be_parsed_is_kept_as_bad_before_the_state_writes_a_new_one() {
        let root = tempfile::tempdir().unwrap();
        let ws = Workspace::open(root.path(), "A1").unwrap();
        for (file, name) in [
            (WorkFile::Watchlist, "watchlist.json"),
            (WorkFile::Origins, "origins.json"),
            (WorkFile::State, "state.json"),
        ] {
            ws.write(file, &format!("garbage of {name}")).unwrap();
        }
        let mut st = state();
        st.load_files(&ws);
        for name in ["watchlist.json", "origins.json", "state.json"] {
            let bad = ws.dir().join(format!("{name}.bad"));
            assert_eq!(
                std::fs::read_to_string(bad).unwrap(),
                format!("garbage of {name}"),
                "{name}"
            );
        }
        assert!(st.watchlist.items().is_empty());
        assert_eq!(st.params, Params::default());

        // The state writes its own files over the bad ones; the copies stay.
        st.workspace = Some(ws.clone());
        st.params.tick_fatigue(5.0);
        st.watchlist.add("600519", watchlist::AddedBy::Player, 1, None).unwrap();
        st.save(SAVE_GAP_US + 1);
        assert!(Params::from_json(&ws.read(WorkFile::State).unwrap().unwrap()).is_ok());
        assert!(Watchlist::from_json(&ws.read(WorkFile::Watchlist).unwrap().unwrap()).is_ok());
        assert_eq!(
            std::fs::read_to_string(ws.dir().join("state.json.bad")).unwrap(),
            "garbage of state.json"
        );

        // A later bad file replaces the older copy; a good one makes no copy.
        ws.write(WorkFile::State, "second garbage").unwrap();
        state().load_files(&ws);
        assert_eq!(
            std::fs::read_to_string(ws.dir().join("state.json.bad")).unwrap(),
            "second garbage"
        );
        ws.write(WorkFile::State, &Params::default().to_json()).unwrap();
        std::fs::remove_file(ws.dir().join("state.json.bad")).unwrap();
        state().load_files(&ws);
        assert!(!ws.dir().join("state.json.bad").exists());
    }

    /// A state of account `A1` whose working folder is under `root`, after a save at `SAVE_GAP_US`.
    fn saved_state(root: &std::path::Path) -> (ChanState, Workspace) {
        let ws = Workspace::open(root, "A1").unwrap();
        let mut st = state();
        st.config.workspace_root = Some(root.to_path_buf());
        st.account = Some("A1".to_string());
        st.workspace = Some(ws.clone());
        st.params.tick_fatigue(1.0);
        st.save(SAVE_GAP_US);
        assert!(!st.any_dirty());
        (st, ws)
    }

    #[test]
    fn a_change_inside_the_save_gap_is_written_by_flush_but_not_by_save() {
        let root = tempfile::tempdir().unwrap();
        let (mut st, ws) = saved_state(root.path());
        assert!(!ws.dir().join("watchlist.json").exists());

        st.watchlist.add("600519", watchlist::AddedBy::Player, 1, None).unwrap();
        st.save(SAVE_GAP_US + 1);
        assert!(st.watchlist.is_dirty());
        assert!(!ws.dir().join("watchlist.json").exists());

        st.flush(SAVE_GAP_US + 2);
        assert!(!st.watchlist.is_dirty());
        let written = Watchlist::from_json(&ws.read(WorkFile::Watchlist).unwrap().unwrap()).unwrap();
        assert_eq!(written.items().len(), 1);
    }

    #[test]
    fn switching_the_account_writes_the_change_the_old_account_had_pending() {
        let root = tempfile::tempdir().unwrap();
        let (mut st, ws) = saved_state(root.path());
        st.watchlist.add("600519", watchlist::AddedBy::Player, 1, None).unwrap();
        st.save(SAVE_GAP_US + 1);
        assert!(!ws.dir().join("watchlist.json").exists());

        st.switch_account(Some("A2".to_string()), SAVE_GAP_US + 2);
        assert!(st.watchlist.items().is_empty());
        assert_eq!(st.account(), Some("A2"));
        let written = Watchlist::from_json(&ws.read(WorkFile::Watchlist).unwrap().unwrap()).unwrap();
        assert_eq!(written.items().len(), 1);

        // Logging out writes what the second account had pending as well.
        st.watchlist.add("000001", watchlist::AddedBy::Player, 2, None).unwrap();
        let second = st.workspace.clone().unwrap();
        st.switch_account(None, SAVE_GAP_US + 3);
        let written = Watchlist::from_json(&second.read(WorkFile::Watchlist).unwrap().unwrap()).unwrap();
        assert_eq!(written.items().len(), 1);
    }

    #[test]
    fn flush_with_nothing_changed_writes_nothing() {
        let root = tempfile::tempdir().unwrap();
        let (mut st, ws) = saved_state(root.path());
        let state_file = ws.dir().join("state.json");
        std::fs::remove_file(&state_file).unwrap();

        st.flush(SAVE_GAP_US + 1);
        assert!(!state_file.exists());
        assert_eq!(st.last_saved_us, SAVE_GAP_US);
    }

    /// Draws a horizontal line and a rectangle of 600519 in the open store of `st`, deleting the
    /// line again, so that there is a drawing and a deleted one.
    fn draw_some(st: &mut ChanState, now_us: u64) {
        use self::drawings::{Actor, DrawingCommand};
        use kunlun_client::Price;
        use kunlun_trading_app::model::chart_objects::{Anchor, Geometry};
        let price = |cents| Price::new(cents, 2).unwrap();
        let point = |t, c| Anchor {
            time_us: t,
            price: price(c),
        };
        let mut line = None;
        for shape in [
            Geometry::HLine { price: price(150_000) },
            Geometry::Rect {
                a: point(1, 100),
                b: point(2, 200),
            },
        ] {
            let cmd = DrawingCommand::Create {
                symbol: "600519".into(),
                shape,
                style: None,
                show_price: None,
                name: None,
                description: None,
            };
            if let drawings::Applied::Created { id, .. } = st.drawings.apply(cmd, Actor::Player, now_us).unwrap() {
                line.get_or_insert(id);
            }
        }
        st.drawings
            .apply(DrawingCommand::Delete { id: line.unwrap() }, Actor::Player, now_us)
            .unwrap();
    }

    #[test]
    fn the_drawings_and_the_trash_are_written_by_save_and_flush_and_read_back_by_the_next_login() {
        let root = tempfile::tempdir().unwrap();
        let (mut st, ws) = saved_state(root.path());
        st.drawings.reset(true);
        draw_some(&mut st, 5);
        assert!(st.drawings.is_dirty() && st.any_dirty());
        // Inside the gap `save` waits; `flush` does not.
        st.save(SAVE_GAP_US + 1);
        assert!(!ws.dir().join("drawings.json").exists());
        st.flush(SAVE_GAP_US + 2);
        assert!(!st.drawings.is_dirty());
        assert!(ws.dir().join("drawings.json").is_file());
        assert!(
            !ws.dir().join("drawings.prev.json").exists(),
            "nothing to keep from before the first write"
        );

        // A new state of the same account reads the drawings and the trash again.
        let mut again = state();
        again.drawings.reset(true);
        again.load_files(&ws);
        assert_eq!(again.drawings.drawings(), st.drawings.drawings());
        assert_eq!(again.drawings.trash(), st.drawings.trash());
        assert_eq!(again.drawings.trash().len(), 1);
        assert!(!again.drawings.is_dirty());
        // Restoring the deleted one works as on the first day.
        use self::drawings::{Actor, DrawingCommand};
        again
            .drawings
            .apply(
                DrawingCommand::UndoDelete {
                    symbol: "600519".into(),
                },
                Actor::Player,
                9,
            )
            .unwrap();
        assert_eq!(again.drawings.drawings().len(), 2);
    }

    #[test]
    fn the_first_write_of_a_day_keeps_the_file_of_before_as_the_previous_one() {
        let root = tempfile::tempdir().unwrap();
        let ws = Workspace::open(root.path(), "A1").unwrap();
        let now = kunlun_trading_app::model::timefmt::now_us();
        let mut st = state();
        st.workspace = Some(ws.clone());
        st.drawings.reset(true);
        draw_some(&mut st, now);
        st.flush(now);
        let first = ws.read(WorkFile::Drawings).unwrap().unwrap();
        assert!(
            !ws.dir().join("drawings.prev.json").exists(),
            "there was no file before the first write"
        );
        // The first write that finds a file keeps it; a later one of the same day does not.
        draw_some(&mut st, now + 1);
        st.flush(now + 2);
        assert_eq!(ws.read(WorkFile::DrawingsPrev).unwrap().unwrap(), first);
        draw_some(&mut st, now + 3);
        st.flush(now + 4);
        assert_eq!(ws.read(WorkFile::DrawingsPrev).unwrap().unwrap(), first);
        // The copy of an earlier day is replaced by the file as it stands before the day's first
        // write; here the clock of the write is a day later than the copy's.
        let tomorrow = now + 86_400_000_000;
        let before = ws.read(WorkFile::Drawings).unwrap().unwrap();
        draw_some(&mut st, tomorrow);
        st.flush(tomorrow);
        let prev = ws.read(WorkFile::DrawingsPrev).unwrap().unwrap();
        assert_eq!(prev, before);
        assert!(DrawingStore::from_json(&prev).is_ok());
        // A file that cannot be read is never taken for the copy.
        ws.write(WorkFile::Drawings, "garbage").unwrap();
        let day_after = tomorrow + 86_400_000_000;
        draw_some(&mut st, day_after);
        st.flush(day_after);
        assert_eq!(ws.read(WorkFile::DrawingsPrev).unwrap().unwrap(), prev);
    }

    #[test]
    fn a_drawings_file_that_cannot_be_read_is_kept_as_bad_and_told_in_the_messages() {
        let root = tempfile::tempdir().unwrap();
        let ws = Workspace::open(root.path(), "A1").unwrap();
        for text in ["garbage", r#"{"version": 2}"#] {
            ws.write(WorkFile::Drawings, text).unwrap();
            let mut st = state();
            st.drawings.reset(true);
            st.load_files(&ws);
            assert!(st.drawings.drawings().is_empty() && st.drawings.trash().is_empty());
            assert_eq!(
                std::fs::read_to_string(ws.dir().join("drawings.json.bad")).unwrap(),
                text
            );
            let told: Vec<String> = st.messages.visible().map(|m| m.text.clone()).collect();
            assert!(told.iter().any(|t| t == ZH.drawings_file_bad), "{told:?}");
        }
    }

    #[test]
    fn switching_the_account_writes_the_old_drawings_and_never_shows_them_to_the_next_account() {
        let root = tempfile::tempdir().unwrap();
        let (mut st, ws) = saved_state(root.path());
        st.drawings.reset(true);
        draw_some(&mut st, 5);
        st.switch_account(Some("A2".to_string()), SAVE_GAP_US + 2);
        assert!(st.drawings.drawings().is_empty() && st.drawings.trash().is_empty());
        assert!(st.drawings.is_bound() && !st.drawings.is_dirty());
        let first = DrawingStore::from_json(&ws.read(WorkFile::Drawings).unwrap().unwrap()).unwrap();
        assert_eq!((first.drawings().len(), first.trash().len()), (1, 1));
        // The second account draws; going back to the first reads the first's own drawings.
        draw_some(&mut st, 7);
        st.switch_account(Some("A1".to_string()), SAVE_GAP_US + 3);
        assert_eq!(st.drawings.drawings().len(), 1);
        assert_eq!(st.drawings.trash().len(), 1);
        st.switch_account(None, SAVE_GAP_US + 4);
        assert!(!st.drawings.is_bound() && st.drawings.drawings().is_empty());
    }

    fn a_scene(reply_us: u64) -> explain::scene::Scene {
        explain::scene::Scene {
            reply_us,
            made_us: reply_us,
            source: explain::Source::Local,
            steps: vec![explain::Step::plain("一句话。")],
            kept: Vec::new(),
            finished: false,
        }
    }

    #[test]
    fn the_explanations_are_written_by_save_and_flush_read_back_at_login_and_reset_with_the_account() {
        let root = tempfile::tempdir().unwrap();
        let (mut st, ws) = saved_state(root.path());
        st.explains.insert(a_scene(30));
        assert!(st.any_dirty());
        st.save(SAVE_GAP_US + 1);
        assert!(!ws.path(WorkFile::Explain(30)).exists(), "inside the gap");
        st.flush(SAVE_GAP_US + 2);
        assert!(!st.explains.is_dirty() && ws.path(WorkFile::Explain(30)).is_file());
        // The next login of the account reads them; another account has none.
        st.switch_account(Some("A2".to_string()), SAVE_GAP_US + 3);
        assert!(st.explains.is_empty());
        st.explains.insert(a_scene(40));
        st.switch_account(Some("A1".to_string()), SAVE_GAP_US + 4);
        assert_eq!(st.explains.ids(), [30]);
        st.switch_account(None, SAVE_GAP_US + 5);
        assert!(st.explains.is_empty());
        let second = Workspace::open(&st.config.root(None), "A2").unwrap();
        assert!(
            second.path(WorkFile::Explain(40)).is_file(),
            "written when the account was left"
        );
        // A scene that was removed loses its file at the next write.
        st.switch_account(Some("A1".to_string()), SAVE_GAP_US + 6);
        st.explains.remove(30);
        st.flush(SAVE_GAP_US + 7);
        assert!(!ws.path(WorkFile::Explain(30)).exists());
    }
}
