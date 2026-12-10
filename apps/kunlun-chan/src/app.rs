//! The window: the trading App's state, drawn in kunlun-chan's own layout.

use std::collections::BTreeMap;
use std::path::PathBuf;

use eframe::glow;
use kunlun_trading_app::app::TradingApp;
use kunlun_trading_app::bridge::repaint_waker;
use kunlun_trading_app::config::AppConfig;
use kunlun_trading_app::logging::SharedLog;
use kunlun_trading_app::model::extra_layer::ExtraLine;
use kunlun_trading_app::model::row_marks::RowMark;
use kunlun_trading_app::model::timefmt::now_us;
use kunlun_trading_app::model::{column_store, instrument_store, price_step};

use crate::ai_setup::AiSetup;
use crate::brain::memory::JsonlMemory;
use crate::brain::redact::Redactor;
use crate::brain::runner::can_autoconnect;
use crate::brain::secrets::secret_set;
use crate::brain::snapshot::SnapshotBuilder;
use crate::brain::tools::MemoryCtx;
use crate::brain::{Brain, BrainCommand, BrainStatus, Who};
use crate::chan::drawings::{Actor, DrawingCommand, DrawingError, Request};
use crate::chan::executor::AppSink;
use crate::chan::layers;
use crate::chan::messages::{Message, Speaker};
use crate::chan::toolreq::ToolServer;
use crate::chan::turns::{self, Mind, StepIn};
use crate::chan::view::Origin;
use crate::chan::ChanState;
use crate::character::emotion::{EmotionEvent, SurpriseCause};
use crate::character::speech::Topic;
use crate::character::{pack_dirs, CharacterState};
use crate::explain_ai::AiSource;
use crate::explain_stage::{self, ExplainStage};
use crate::sound::{self, Player};
use crate::ui::bullbear_strip::StripCache;
use crate::ui::character_panel::{character_dirs, Portrait};
use crate::ui::drawing_delete;
use crate::ui::drawing_dialog::{self, DrawingUi};
use crate::ui::help;
use crate::ui::messages;
use crate::ui::settings::SettingsUi;
use crate::ui::watch_ticker::TickerState;
use kunlun_trading_app::model::brand::Brand;

/// The least time between two snapshots for the tools, in microseconds.
pub const SNAPSHOT_GAP_US: u64 = 1_000_000;
/// The least time between two rebuilds of the filter, in microseconds.
pub const REDACTOR_GAP_US: u64 = 5_000_000;

/// The window's state.
pub struct ChanApp {
    /// The trading App's state: the session, the models, the forms, the chart
    pub trading: TradingApp,
    /// The portrait of the left column
    pub(crate) portrait: Portrait,
    /// What the program knows and keeps of the account
    pub chan: ChanState,
    /// The character: her animation, her face and her timers
    pub character: CharacterState,
    /// The explanation of a reply: its player, its bubble's state and the order form's guard
    pub explain: ExplainStage,
    /// The settings window
    pub(crate) settings: SettingsUi,
    /// The AI settings in force
    pub ai: AiSetup,
    /// The link to the model
    pub brain: Brain,
    /// What the player is typing in the chat
    pub(crate) chat_input: String,
    /// A model that stands in for the AI link; the tests set it, the window never does
    pub mind_override: Option<Box<dyn Mind>>,
    /// A fixed time for the rounds and the settlement of every frame; the tests set it, the window
    /// never does
    pub turns_clock: Option<u64>,
    /// The key list window is open
    pub help_open: bool,
    /// The About window is open
    pub about_open: bool,
    /// What the panels of the drawings keep: the properties window, the menu, the list's choice
    pub drawing_ui: DrawingUi,
    /// The bull and bear bar of the shown symbol
    pub(crate) strip: StripCache,
    /// The watch strip above the chart: where its text stands and the entry right-clicked
    pub(crate) ticker: TickerState,
    /// The time of the newest message the player has seen in the messages tab
    pub(crate) messages_seen_us: u64,
    /// The window's title as it was last set
    title: String,
    /// The sound output, opened when the first sound is due
    sound: Option<Player>,
    sound_tried: bool,
    /// The window asked to close while she has open or queued orders, and waits for the answer
    pub(crate) close_prompt: bool,
    close_confirmed: bool,
    tool_server: ToolServer,
    snapshots: SnapshotBuilder,
    pub(crate) bound: Option<(String, PathBuf)>,
    shown_lines: Vec<ExtraLine>,
    shown_marks: BTreeMap<String, RowMark>,
    shown_drawings: Option<u64>,
    /// The drawings the chart was last given drawn stronger
    shown_emphasis: Vec<u64>,
    chat_read: u64,
    last_snapshot_us: u64,
    last_redactor_us: u64,
}

impl ChanApp {
    /// A window around a new trading state. The tabs' hidden columns, the price steps and the
    /// instrument master's cache are kept under `exe_dir` when there is one. It takes no update lock and starts no
    /// update.
    pub fn new(
        ctx: &egui::Context,
        cfg: AppConfig,
        log: SharedLog,
        log_file: Option<PathBuf>,
        exe_dir: Option<PathBuf>,
    ) -> Self {
        let retry_us = cfg.bars_retry_s.saturating_mul(1_000_000);
        let chan = ChanState::new(exe_dir.clone(), repaint_waker(ctx), retry_us);
        let mut trading = TradingApp::new(ctx, cfg, log, log_file);
        if let Some(dir) = &exe_dir {
            trading = trading
                .with_column_file(Some(column_store::file_in(dir)))
                .with_instrument_file(Some(instrument_store::file_in(dir)))
                .with_price_step_file(Some(price_step::file_in(dir)));
        }
        // The login screen shows her picture and name.
        trading.brand = Some(Brand {
            name: crate::i18n::title_of(&chan.config.name),
            logo_png: ICON_PNG,
        });
        // The messages are a tab of the trading column, the one in view at start.
        trading.host_tab = Some(messages::tab(0, false));
        trading.select_host_tab();
        ChanApp {
            trading,
            portrait: Portrait::new(character_dirs(exe_dir.as_deref())),
            chan,
            character: CharacterState::new(ctx, &pack_dirs(exe_dir.as_deref())),
            explain: ExplainStage::new(Box::<AiSource>::default()),
            settings: SettingsUi::default(),
            ai: AiSetup::load(exe_dir.as_deref(), None),
            brain: Brain::new(repaint_waker(ctx)),
            chat_input: String::new(),
            mind_override: None,
            turns_clock: None,
            help_open: false,
            about_open: false,
            drawing_ui: DrawingUi::default(),
            strip: StripCache::default(),
            ticker: TickerState::default(),
            messages_seen_us: 0,
            title: String::new(),
            sound: None,
            sound_tried: false,
            close_prompt: false,
            close_confirmed: false,
            tool_server: ToolServer::default(),
            snapshots: SnapshotBuilder::default(),
            bound: None,
            shown_lines: Vec::new(),
            shown_marks: BTreeMap::new(),
            shown_drawings: None,
            shown_emphasis: Vec::new(),
            chat_read: 0,
            last_snapshot_us: 0,
            last_redactor_us: 0,
        }
    }

    /// One frame; the window and the tests both call it.
    pub fn frame(&mut self, ctx: &egui::Context) {
        self.show_name(ctx);
        self.trading.pump(ctx);
        let now = now_us();
        self.chan.observe(&self.trading, now);
        if let Some(wait) = self.chan.feed(&self.trading, now) {
            ctx.request_repaint_after(wait);
        }
        self.pause_key(ctx, now);
        help::take_key(self, ctx);
        self.drive_turns(ctx, self.turns_clock.unwrap_or(now));
        self.drive_ai(ctx, now);
        explain_stage::frame(self, ctx, now);
        self.character.set_hidden(self.chan.config.hide_character);
        self.character.chart_holds_click = self.trading.chart_objects.claimed_secondary();
        self.character.step(ctx, &mut self.chan, &self.trading.chart_view, now);
        self.sync_layers();
        self.sync_drawings(now);
        crate::layout::show(self, ctx);
        self.drawing_keys(ctx, now);
        self.trading.settle(ctx);
    }
}

/// The window icon and the picture of the login screen: her head on a dark-blue square.
pub static ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

impl ChanApp {
    /// Shows the name she was given: the strings of this frame, the window's title and the name on
    /// the login screen follow the settings.
    fn show_name(&mut self, ctx: &egui::Context) {
        crate::i18n::set_name(&self.chan.config.name);
        let title = crate::i18n::title_of(&self.chan.config.name);
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.trading.brand = Some(Brand {
                name: title.clone(),
                logo_png: ICON_PNG,
            });
            self.title = title;
        }
    }

    /// Gives her the name `name` (blank: the default) and keeps it; a link to her AI is made again
    /// so that she knows it.
    pub fn rename(&mut self, name: &str) -> std::io::Result<()> {
        let name = crate::i18n::clean_name(name);
        if name == self.chan.config.name {
            return Ok(());
        }
        self.chan.config.name = name;
        let saved = self.chan.config.save(self.chan.exe_dir());
        if !matches!(self.brain.status, BrainStatus::Disconnected) {
            self.connect_ai();
        }
        saved
    }
}

impl ChanApp {
    /// Hands the trading App the lines and the marks of the account when they differ from what it
    /// was last given; logged out, both are empty.
    pub fn sync_layers(&mut self) {
        let (lines, marks) = match self.chan.view.as_ref().filter(|_| self.trading.is_logged_in()) {
            Some(view) => (
                layers::extra_lines(&view.orders),
                layers::row_marks(view, &self.chan.trades),
            ),
            None => (Vec::new(), BTreeMap::new()),
        };
        if lines != self.shown_lines {
            self.trading.chart_extra.set(lines.clone());
            self.shown_lines = lines;
        }
        if marks != self.shown_marks {
            self.trading.row_marks.set(marks.clone());
            self.shown_marks = marks;
        }
    }

    /// Tells the player in the messages that the drawings refused something.
    pub(crate) fn tell_drawing_error(&mut self, error: DrawingError, now: u64) {
        let text = format!("{}{}", crate::i18n::ZH.drawing_failed, crate::i18n::named(error.text()));
        self.chan.messages.push(Message::new(now, Speaker::System, text));
    }

    /// Takes what the pointer did on the chart into the drawings and gives the chart the drawings,
    /// the tool, the pen and the selection when they differ from what it holds: a drawing made or moved is
    /// applied for the player (a refusal is told in the messages), what the pointer asked of the
    /// panels (the properties of a drawing, its menu) is handed to them, and the chart is given the
    /// list again only when the store's revision changed. Another account's drawings leave no
    /// window or menu behind, and a drawing of a symbol the chart has left is not selected any more, so
    /// that the Delete key never deletes what is not on screen.
    pub fn sync_drawings(&mut self, now: u64) {
        if self.drawing_ui.account.as_deref() != self.chan.account() {
            self.drawing_ui.account = self.chan.account().map(str::to_string);
            self.drawing_ui.dialog = None;
            self.drawing_ui.menu = None;
            self.drawing_ui.delete_menu = None;
            self.drawing_ui.confirm = None;
            self.drawing_ui.flyout = None;
            self.drawing_ui.folded_groups.clear();
            self.trading.chart_objects.set_preview(None);
        }
        for event in self.trading.chart_objects.take_events() {
            if let Err(e) = self.chan.drawings.on_event(event, now) {
                self.tell_drawing_error(e, now);
            }
        }
        for request in self.chan.drawings.take_requests() {
            match request {
                Request::Properties(id) => drawing_dialog::open(self, id, false, now),
                Request::NewText(id) => drawing_dialog::open(self, id, true, now),
                Request::Menu { id, at } => self.drawing_ui.menu = Some((id, at)),
            }
        }
        let left = self.chan.drawings.selected().and_then(|id| self.chan.drawings.get(id));
        if left.is_some_and(|d| self.trading.chart_symbol().is_some_and(|s| s != d.symbol)) {
            self.chan.drawings.select(None);
        }
        let revision = self.chan.drawings.revision();
        if self.shown_drawings != Some(revision) || self.shown_emphasis != self.explain.emphasis {
            let objects = self.chan.drawings.chart_objects_stressed(&self.explain.emphasis);
            self.trading.chart_objects.set(objects);
            self.shown_drawings = Some(revision);
            self.shown_emphasis.clone_from(&self.explain.emphasis);
        }
        self.sync_drawing_view();
    }

    /// Gives the chart the tool, the pen and the selection of the store when they differ from its own.
    fn sync_drawing_view(&mut self) {
        let store = &self.chan.drawings;
        if self.trading.chart_objects.selected() != store.selected() {
            self.trading.chart_objects.select(store.selected());
        }
        if self.trading.chart_objects.tool() != store.tool() {
            self.trading.chart_objects.set_tool(store.tool());
        }
        self.trading.chart_objects.set_pen(store.pen());
    }

    /// The keys of the drawings, after the chart took its own. Escape, which the chart used up when
    /// it gave up a gesture, closes the menu (or the question of what to delete, or the choice
    /// before it, or the panel beside the strip), or else drops the properties window (as its cancel button), or else lets go of
    /// the tool, or else takes the selection away, or else ends the explanation that is on; the last
    /// three leave it to a text field in use. Delete
    /// deletes the selected drawing and Ctrl+Z brings back the one of the chart's symbol deleted last,
    /// wherever the pointer is, but not while a text field has the keyboard.
    fn drawing_keys(&mut self, ctx: &egui::Context, now: u64) {
        if !self.trading.is_logged_in() {
            return;
        }
        let typing = ctx.wants_keyboard_input();
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.drawing_ui.menu.take().is_some()
                || drawing_delete::close(self)
                || self.drawing_ui.flyout.take().is_some()
            {
                return;
            }
            if drawing_dialog::is_open(self) {
                drawing_dialog::cancel(self, now);
                return;
            }
            if !typing {
                if self.chan.drawings.tool().is_some() {
                    self.chan.drawings.set_tool(None);
                } else if self.chan.drawings.selected().is_some() {
                    self.chan.drawings.select(None);
                } else if self.explain.player.is_active() {
                    explain_stage::stop(self);
                }
                self.sync_drawing_view();
            }
            return;
        }
        if typing {
            return;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Delete)) {
            if let Some(id) = self.chan.drawings.selected() {
                if let Err(e) = self
                    .chan
                    .drawings
                    .apply(DrawingCommand::Delete { id }, Actor::Player, now)
                {
                    self.tell_drawing_error(e, now);
                }
            }
        } else if ctx.input(|i| i.key_pressed(egui::Key::Z) && i.modifiers.command && !i.modifiers.shift) {
            crate::ui::drawing_list::undo_delete(self, now);
        }
    }

    /// Plays the sounds that were asked for, when the build has sound and the setting is on; in
    /// any other case they are dropped.
    fn play_sounds(&mut self) {
        let due = std::mem::take(&mut self.chan.sounds);
        if due.is_empty() || !self.chan.config.sound || !sound::BUILT {
            return;
        }
        if !self.sound_tried {
            self.sound_tried = true;
            self.sound = Player::new(sound::sound_dirs(&character_dirs(self.chan.exe_dir())));
        }
        if let Some(player) = &mut self.sound {
            for event in due {
                player.play(event);
            }
        }
    }

    /// Reads the tags of advice and warning out of what she finished saying in the chat.
    fn read_chat_words(&mut self, now: u64) {
        let mut newest = self.chat_read;
        for line in &self.brain.lines {
            if line.who == Who::Chan && !line.streaming && !line.failed && line.id > self.chat_read {
                self.chan.player.read_words(&line.text, now);
                newest = newest.max(line.id);
            }
        }
        self.chat_read = newest;
    }

    /// The space bar pauses and resumes her, unless a field or a focused widget has the keyboard.
    fn pause_key(&mut self, ctx: &egui::Context, now: u64) {
        if !self.trading.is_logged_in() || ctx.wants_keyboard_input() || ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Space)) {
            self.chan.toggle_pause(now);
        }
    }

    /// One frame of the round driver: what happened to the orders, the schedule, the answer of the
    /// model and what it decided. Orders go out through the trading App's session.
    pub fn drive_turns(&mut self, ctx: &egui::Context, now: u64) {
        let redactor = self.brain.shared.redactor.load_full();
        let tz = self.trading.cfg.tz.clone();
        let chart = self.trading.chart_view;
        let chart_symbol = self.trading.chart_symbol().map(str::to_string);
        let names: std::collections::BTreeMap<String, String> = self
            .chan
            .attention()
            .iter()
            .map(|a| a.symbol.clone())
            .chain(chart_symbol.clone())
            .filter_map(|symbol| {
                self.trading
                    .instruments
                    .name(&symbol)
                    .map(|n| (symbol.clone(), n.to_string()))
            })
            .collect();
        let name_of = |s: &str| names.get(s).cloned();
        let input = StepIn {
            now_us: now,
            tz: &tz,
            chart: &chart,
            redactor: &redactor,
            names: &name_of,
            chart_symbol: chart_symbol.as_deref(),
        };
        let mut sink = AppSink(&mut self.trading);
        let out = match self.mind_override.as_mut() {
            Some(mind) => turns::drive(&mut self.chan, &mut sink, mind.as_mut(), &input),
            None => turns::drive(&mut self.chan, &mut sink, &mut self.brain, &input),
        };
        for event in out.events {
            self.chan.sounds.extend(sound::sound_for_param(&event));
            self.character.apply_event(&mut self.chan.params, event);
        }
        self.play_sounds();
        if let Some(wait) = turns::next_wake(&self.chan, now) {
            ctx.request_repaint_after(wait);
        }
    }

    /// Whether closing the window leaves something of hers unattended: an open or a queued order.
    pub fn needs_close_warning(&self) -> bool {
        self.chan
            .view
            .as_ref()
            .is_some_and(|view| view.orders.iter().any(|o| o.origin == Origin::Chan && o.is_open()))
    }

    /// The filter for what the program sends, built from the state of the trading App.
    fn rebuild_redactor(&mut self) {
        let exe_dir = self.chan.exe_dir().map(std::path::Path::to_path_buf);
        let root = self.chan.config.root(exe_dir.as_deref());
        let token = self.brain.mcp_token();
        let set = secret_set(&self.trading, &self.ai.env, token.as_deref(), exe_dir.as_deref(), &root);
        self.brain.set_redactor(Redactor::build(set));
    }

    /// Connects to what the AI settings choose, or lets go of the connection when they choose
    /// nothing that can be used without asking.
    pub fn connect_ai(&mut self) {
        self.ai.name = self.chan.config.name.clone();
        // What is connected by hand is what the next start connects to by itself.
        if !self.ai.cfg.configured {
            let cfg = self.ai.cfg.clone();
            if let Err(e) = self.ai.save(cfg) {
                tracing::warn!("chan.ai: save.failed err=\"{e}\"");
            }
        }
        self.rebuild_redactor();
        match self.ai.request() {
            Some(req) => self.brain.send(BrainCommand::Connect(Box::new(req))),
            None => self.brain.send(BrainCommand::Disconnect),
        }
    }

    /// Another account's working folder opened (or none): the settings, the chat history, the
    /// memory and the filter are the account's.
    fn bind_ai(&mut self, bound: Option<&PathBuf>) {
        let exe_dir = self.chan.exe_dir().map(std::path::Path::to_path_buf);
        self.ai = AiSetup::load(exe_dir.as_deref(), bound.map(PathBuf::as_path));
        self.ai.name = self.chan.config.name.clone();
        self.settings.ai.reset();
        self.tool_server.clear();
        self.brain.bind_sessions(bound.map(|d| d.join("sessions")).as_deref());
        self.brain.shared.tools.bind_memory(bound.map(|d| MemoryCtx {
            memory: JsonlMemory::open(&d.join(crate::workspace::WorkFile::Memory.relative())),
            user_md: d.join(crate::workspace::WorkFile::UserMd.relative()),
        }));
        self.rebuild_redactor();
        if bound.is_some() && can_autoconnect(&self.ai.cfg, &self.ai.env) {
            self.connect_ai();
        } else {
            self.brain.send(BrainCommand::Disconnect);
        }
    }

    /// What goes between the window and the AI thread each frame.
    fn drive_ai(&mut self, ctx: &egui::Context, now: u64) {
        self.brain.poll(now);
        let bound = self
            .chan
            .account()
            .map(str::to_string)
            .zip(self.chan.workspace.as_ref().map(|w| w.dir().to_path_buf()));
        if bound != self.bound {
            self.bound = bound.clone();
            self.bind_ai(bound.as_ref().map(|(_, d)| d));
        }
        if now.saturating_sub(self.last_redactor_us) >= REDACTOR_GAP_US {
            self.last_redactor_us = now;
            self.rebuild_redactor();
        }
        self.read_chat_words(now);
        self.tool_server
            .serve(&self.brain.requests, &self.trading, &mut self.chan, now);
        self.chan.temp_symbols = self.tool_server.symbols();
        for symbol in &self.explain.wanted {
            if !self.chan.temp_symbols.contains(symbol) {
                self.chan.temp_symbols.push(symbol.clone());
            }
        }
        while let Ok(face) = self.brain.faces.try_recv() {
            let event = match face.as_str() {
                "happy" => Some(EmotionEvent::ProfitExit { r: 0.0, streak: 0 }),
                "sad" => Some(EmotionEvent::StopOut),
                "surprised" => Some(EmotionEvent::Surprised(SurpriseCause::Gap)),
                _ => None,
            };
            if let Some(e) = event {
                self.character.express(e);
            }
        }
        let live = self.bound.is_some()
            && !matches!(
                self.brain.status,
                BrainStatus::Disconnected | BrainStatus::Failed { .. }
            );
        if live {
            if now.saturating_sub(self.last_snapshot_us) >= SNAPSHOT_GAP_US {
                self.last_snapshot_us = now;
                let emotion = self.character.playing().map_or("idle_calm", |c| c.name());
                let snapshot = self.snapshots.build(&self.trading, &self.chan, emotion, now);
                self.brain.shared.hub.publish(snapshot);
            }
            ctx.request_repaint_after(std::time::Duration::from_micros(SNAPSHOT_GAP_US));
        }
        let talking = self.brain.running.is_some()
            && self
                .brain
                .lines
                .last()
                .is_some_and(|l| l.streaming && !l.text.is_empty());
        self.character.chatting = talking;
        // While the script of an explanation is written she looks as if she thinks, too.
        let writing = self.explain.player.is_preparing();
        self.character.deciding = self.chan.turns.is_active() || (self.brain.thinking && !talking) || writing;
        let topic = Topic {
            tool: self.brain.tool.clone(),
            round: self.chan.turns.active_kind(),
            chat: self.brain.running.is_some(),
            explaining: writing,
        };
        if topic != self.character.topic {
            self.character.topic = topic;
        }
    }
}

impl ChanApp {
    /// The reminder that closing the window leaves her orders unattended; the player may stay or
    /// close anyway.
    fn close_window(&mut self, ctx: &egui::Context) {
        let mut stay = false;
        let mut close = false;
        egui::Window::new(crate::i18n::named(crate::i18n::ZH.close_title).into_owned())
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.label(crate::i18n::named(crate::i18n::ZH.close_body).into_owned());
                ui.horizontal(|ui| {
                    close = ui.button(crate::i18n::ZH.close_anyway).clicked();
                    stay = ui.button(crate::i18n::ZH.close_stay).clicked();
                });
            });
        if close {
            self.close_prompt = false;
            self.close_confirmed = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if stay {
            self.close_prompt = false;
        }
    }
}

impl eframe::App for ChanApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().close_requested()) && !self.close_confirmed && self.needs_close_warning() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_prompt = true;
        }
        self.frame(ctx);
        if self.close_prompt {
            self.close_window(ctx);
        }
    }

    fn on_exit(&mut self, gl: Option<&glow::Context>) {
        self.chan.flush(now_us());
        eframe::App::on_exit(&mut self.trading, gl);
    }
}
