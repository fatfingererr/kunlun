//! The stage of an explanation: what the player's window does while she explains a chat reply.
//!
//! The player of the steps ([`Player`]) is pure; this is where what it asks for is carried out on
//! the window's things, once a frame: the order form's symbol is set (after the form was put
//! away), the drawings are made in the reply's group, her face changes, the one line of what was
//! drawn is written at the end. Starting also lives here: the data the sheet needs is waited for, a
//! script is asked of a [`ScriptSource`], and what comes back is played.
//!
//! The order form is the player's. Before the first change of symbol the whole form is kept, a
//! change of symbol empties the price and the quantity first (an order with no quantity cannot be
//! sent), and every frame the form is compared with what the stage last left in it: any difference,
//! or a press of the mouse on the form, hands the form to the player for good, the explanation
//! stops where it is, and nothing is put back. Only a form the player never touched is restored at
//! the end. Nothing here sends an order.
//!
//! A sentence that draws also has her hand point at the price it draws at, for as long as that
//! sentence is in the bubble, paused or not: the hand follows the price when the chart is scaled, and
//! comes down when another sentence is on or the bubble goes (the chart tells where it drew its plot
//! a frame after it holds a drawing, so the stage looks again often until it knows). The drawings of
//! the sentence that is on are kept in
//! [`ExplainStage::emphasis`] until the sentence ends, for the window to give the chart drawn
//! stronger; nothing of that reaches the store.

use std::collections::BTreeMap;
use std::time::Duration;

use egui::{Context, Pos2, Rect, Vec2};
use kunlun_client::Price;
use kunlun_trading_app::model::chart_objects::{Geometry, Projection};
use kunlun_trading_app::model::input::OrderForm;
use kunlun_trading_app::model::positions::shanghai_day;
use kunlun_trading_app::model::timefmt::now_us;

use crate::app::ChanApp;
use crate::brain::{Brain, Effort, Who};
use crate::chan::clock::hhmm;
use crate::chan::drawings::{Applied, GroupedDrawing};
use crate::chan::explain::mention::{Named, Vocabulary};
use crate::chan::explain::player::{Effect, End, PauseBy, Player, View};
use crate::chan::explain::prompt::Length;
use crate::chan::explain::scene::Scene;
use crate::chan::explain::sheet::{self, Inputs, Sheet};
use crate::chan::explain::{with_notice, words, Mood, Planned, Source, Step};
use crate::chan::journal;
use crate::chan::messages::{Message, Speaker};
use crate::character::emotion::{EmotionEvent, SurpriseCause};
use crate::character::point;
use crate::i18n::{fill, ZH};

/// How long the stage waits for the bars of the symbols the reply names before it makes the sheet
/// with what it has, in microseconds.
const DATA_WAIT_US: u64 = 6_000_000;
/// How often the stage looks again while it waits for data or for a script, in microseconds.
const GATHER_POLL_US: u64 = 100_000;
/// How many of the player's latest lines are read for the words they know.
const PLAYER_LINES_READ: usize = 30;
/// How long the stage asks for frames of its own to find where a price is on the chart, in
/// microseconds. The chart tells where it drew its plot a frame after what it was given is on it.
const POINT_WAIT_US: u64 = 1_000_000;
/// How often the stage looks again for where a price is on the chart, in microseconds.
const POINT_POLL_US: u64 = 50_000;

/// What a script is asked for: everything a source needs to make the steps of a reply.
#[derive(Debug, Clone)]
pub struct ScriptRequest {
    /// The key of the reply: the time it was written to the chat file
    pub reply_us: u64,
    /// The reply, Markdown
    pub reply: String,
    /// The player's line it answers; empty when she spoke first
    pub player: String,
    /// The names symbols are found by
    pub vocabulary: Vocabulary,
    /// The prices of the symbols the reply names, as they were when it was written
    pub sheet: Sheet,
    /// The last price of the symbols that have bars
    pub last_prices: Vec<(String, Price)>,
    /// The symbols the reply and the player's line name, in the order they come
    pub named: Vec<String>,
    /// The symbol the chart shows now, with its name, as it is written in a prompt
    pub chart: Option<String>,
    /// The time now, by the wall clock, in microseconds
    pub wall_us: u64,
    /// The words of hers the player knows
    pub known: Vec<&'static str>,
    /// What she keeps of the player; blank when nothing
    pub user_md: String,
    /// The player's own style rules for the explanation (`EXPLAIN.md`); blank when there is none
    pub style_md: String,
    /// How long the explanation is to be
    pub length: Length,
    /// How hard the model is asked to think about the script
    pub effort: Effort,
}

/// What a source says to a request.
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptAnswer {
    /// Not yet
    Waiting,
    /// The steps to play and where they came from
    Ready {
        /// Where the steps came from
        source: Source,
        /// The steps
        steps: Vec<Step>,
        /// A sentence to say before the steps, which are not kept with it
        notice: Option<String>,
    },
}

/// Where the steps of an explanation come from. The stage asks once, then asks again for the
/// answer every frame until it is [`ScriptAnswer::Ready`]; a request that is dropped (the player
/// stopped, another reply was asked for, the account left) is told with [`ScriptSource::cancel`].
/// A source that asks the model does it through the `brain`.
pub trait ScriptSource {
    /// Starts making the steps of `request`.
    fn ask(&mut self, brain: &mut Brain, request: ScriptRequest);
    /// The answer to the request of the reply `reply_us`.
    fn poll(&mut self, brain: &mut Brain, reply_us: u64) -> ScriptAnswer;
    /// Gives up the request that is open.
    fn cancel(&mut self, brain: &mut Brain);
}

/// What the player asked of the bubble.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Act {
    /// The sentence before
    Prev,
    /// The sentence after
    Next,
    /// Pause, or go on when paused
    Toggle,
    /// End the explanation
    End,
    /// Begin (or go on) with the order form put away
    Yes,
    /// Do not begin
    No,
}

/// What the explanation of a reply is doing, as the chat's buttons show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    /// A script is being waited for, for this many seconds
    Waiting(u64),
    /// Sentences are being said (or asked about)
    Playing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunPhase {
    /// The bars of the symbols the reply names are being waited for
    Gathering { since_us: u64 },
    /// The script is asked for
    Asked,
    /// The steps are playing
    Playing,
}

/// The explanation that is on.
#[derive(Debug)]
struct Run {
    reply_us: u64,
    reply: String,
    player: String,
    phase: RunPhase,
    /// The scene was made for this run, so a refusal to begin takes it away again
    created: bool,
    /// How long the script is asked to be
    length: Length,
    /// The scene in the store is the one that is played, so that hearing it to the end counts for it
    records: bool,
    /// The names of the symbols and the symbols the texts name, found once for the whole run
    names: Option<Names>,
    /// The drawing made for each (step, drawing) of the steps
    made: BTreeMap<(usize, usize), u64>,
    /// How many drawings were made for each symbol, in the order the symbols were first drawn on
    drawn: Vec<(String, usize)>,
}

/// What the reply and the player's line name.
#[derive(Debug)]
struct Names {
    vocabulary: Vocabulary,
    named: Vec<String>,
}

/// What the stage keeps of the order form: the form as the player had it, what the stage left in it
/// last, and whether the player has taken it back since.
#[derive(Debug, Default)]
struct FormGuard {
    original: Option<OrderForm>,
    left: Option<OrderForm>,
    touched: bool,
}

/// Her head, or the badge that stands for it, as an ellipse: what the tail of the bubble starts at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Head {
    /// The middle
    pub center: Pos2,
    /// Half the width and half the height
    pub radii: Vec2,
}

impl Head {
    /// The point of the outline in the direction of `target` from the middle; the middle itself
    /// when `target` is there.
    pub fn edge_toward(&self, target: Pos2) -> Pos2 {
        let d = target - self.center;
        let k = ((d.x / self.radii.x).powi(2) + (d.y / self.radii.y).powi(2)).sqrt();
        if k < 1e-6 {
            self.center
        } else {
            self.center + d / k
        }
    }
}

/// Where things are on the screen, as the last frame drew them.
#[derive(Debug, Clone, Copy, Default)]
pub struct Spots {
    /// The chart's area
    pub chart: Option<Rect>,
    /// The area of the order form
    pub form: Option<Rect>,
    /// The keyboard is in a field of the order form
    pub form_focus: bool,
    /// Her head (or, with the figure hidden, the badge) the bubble's tail starts at
    pub head: Option<Head>,
    /// The middle of her chest, where the bubble stands when the chart is too narrow for it
    pub chest: Option<Pos2>,
}

/// A price her hand points at while a sentence is on.
#[derive(Debug, Clone)]
struct PointAsk {
    symbol: String,
    price: f64,
    /// The sentence that asked
    step: Option<usize>,
    /// When that sentence began, in microseconds of the stage's clock
    since_us: u64,
    /// The band of the chart the price was last found in
    band: Option<u8>,
}

/// The stage's state.
pub struct ExplainStage {
    /// The player of the steps
    pub player: Player,
    /// A fixed time for the player; the tests set it, the window never does
    pub clock: Option<u64>,
    /// The drawings the sentence that is on talks about; the chart draws them stronger
    pub emphasis: Vec<u64>,
    /// The sentence the emphasis belongs to
    emphasis_step: Option<usize>,
    /// The price her hand points at while the sentence that asked is on
    point: Option<PointAsk>,
    /// Symbols whose bars the feed is asked to load, for the sheet
    pub wanted: Vec<String>,
    /// Where the bubble stood in the last frame, when one was up
    pub bubble: Option<Rect>,
    spots: Spots,
    current: Option<Run>,
    scripts: Box<dyn ScriptSource>,
    guard: FormGuard,
    account: Option<String>,
}

impl ExplainStage {
    /// A stage whose scripts come from `scripts`.
    pub fn new(scripts: Box<dyn ScriptSource>) -> Self {
        ExplainStage {
            player: Player::new(),
            clock: None,
            emphasis: Vec::new(),
            emphasis_step: None,
            point: None,
            wanted: Vec::new(),
            bubble: None,
            spots: Spots::default(),
            current: None,
            scripts,
            guard: FormGuard::default(),
            account: None,
        }
    }

    /// Whether something of an explanation is on: a script is awaited, or the bubble is up.
    pub fn is_busy(&self) -> bool {
        self.current.is_some() || self.player.is_active()
    }

    /// The time the player runs on: the fixed one of the tests, else the wall clock.
    pub fn now(&self) -> u64 {
        self.clock.unwrap_or_else(now_us)
    }

    /// Where things stood in the last frame.
    pub fn spots(&self) -> Spots {
        self.spots
    }

    /// Notes where the chart is.
    pub fn set_chart(&mut self, rect: Rect) {
        self.spots.chart = Some(rect);
    }

    /// Notes where the order form is.
    pub fn set_form(&mut self, rect: Rect) {
        self.spots.form = Some(rect);
    }

    /// Notes whether the keyboard is in a field of the order form.
    pub fn set_form_focus(&mut self, focus: bool) {
        self.spots.form_focus = focus;
    }

    /// Notes where her head and her chest are.
    pub fn set_figure(&mut self, head: Head, chest: Pos2) {
        self.spots.head = Some(head);
        self.spots.chest = Some(chest);
    }

    /// The reply being explained, while one is.
    pub fn reply(&self) -> Option<u64> {
        self.current.as_ref().map(|r| r.reply_us)
    }

    /// What the explanation of `reply_us` is doing, if it is the one that is on.
    pub fn activity(&self, reply_us: u64) -> Option<Activity> {
        let run = self.current.as_ref().filter(|r| r.reply_us == reply_us)?;
        if self.player.is_preparing() || run.phase != RunPhase::Playing {
            Some(Activity::Waiting(self.player.waited_us() / 1_000_000))
        } else {
            Some(Activity::Playing)
        }
    }

    /// Whether the player has taken the order form back from the explanation.
    pub fn form_is_the_players(&self) -> bool {
        self.guard.touched
    }

    /// Whether the speech bubble is up: something is being prepared, asked about, said or held.
    pub fn bubble_is_up(&self) -> bool {
        self.player.is_active()
    }
}

/// What the window shows of the chart, as the player of the steps reads it. A chart with nothing
/// drawn on it leaves no record of where it is, so then its symbol is all there is to wait for.
struct Seen {
    chart: Option<String>,
    projection: Option<String>,
}

impl Seen {
    fn of(app: &ChanApp) -> Seen {
        let chart = app.trading.chart_symbol().map(str::to_string);
        let layer = &app.trading.chart_objects;
        let projection = if layer.is_empty() {
            chart.clone()
        } else {
            layer.projection().map(|p| p.symbol.clone())
        };
        Seen { chart, projection }
    }

    fn view(&self) -> View<'_> {
        View {
            chart_symbol: self.chart.as_deref(),
            projection_symbol: self.projection.as_deref(),
        }
    }
}

/// Whether the form holds a price or a quantity.
fn filled(form: &OrderForm) -> bool {
    !form.price.trim().is_empty() || !form.qty.trim().is_empty()
}

/// Whether the player is in the middle of the order form: it holds a price or a quantity, or the
/// keyboard is in one of its fields (a symbol being typed leaves the price and the quantity empty).
fn holds_something(app: &ChanApp) -> bool {
    filled(&app.trading.order_form) || app.explain.spots.form_focus
}

/// Whether two forms hold the same of what the player types and picks; the flags of the suggestions
/// and the symbol the quantity was typed for are the window's own and do not count, and neither does
/// the form writing a price out with two decimals when its field is left.
fn same(a: &OrderForm, b: &OrderForm) -> bool {
    let price = |form: &OrderForm| {
        let mut form = form.clone();
        form.tidy_price();
        form.price
    };
    a.symbol == b.symbol
        && a.side == b.side
        && a.ord_type == b.ord_type
        && a.tif == b.tif
        && price(a) == price(b)
        && a.qty == b.qty
}

/// Forgets what the form was and keeps an eye on what it is now.
fn track_form(app: &mut ChanApp) {
    app.explain.guard = FormGuard {
        original: None,
        left: Some(app.trading.order_form.clone()),
        touched: false,
    };
}

/// Compares the form with what the stage left in it and looks for a press on it; a difference or a
/// press hands the form to the player and pauses the explanation where it is.
fn watch_form(app: &mut ChanApp, ctx: &Context, now: u64) {
    if !app.explain.player.is_playing() || app.explain.guard.touched {
        return;
    }
    let Some(left) = app.explain.guard.left.as_ref() else {
        return;
    };
    let form = &app.trading.order_form;
    let differs = !same(left, form);
    let pressed = ctx.input(|i| {
        i.pointer.any_pressed()
            && i.pointer
                .interact_pos()
                .zip(app.explain.spots.form)
                .is_some_and(|(at, rect)| rect.contains(at))
    });
    if !differs && !pressed {
        return;
    }
    let only_symbol = differs && {
        let mut moved = left.clone();
        moved.symbol.clone_from(&form.symbol);
        same(&moved, form)
    };
    app.explain.guard.touched = true;
    let by = if only_symbol { PauseBy::Symbol } else { PauseBy::Form };
    app.explain.player.pause(now, by);
}

/// Puts the form away for the first change of symbol and sets the symbol; a form the player has
/// taken back and filled is not touched.
fn pick_symbol(app: &mut ChanApp, code: &str) {
    let guard = &mut app.explain.guard;
    let form = &mut app.trading.order_form;
    if guard.touched && filled(form) {
        return;
    }
    if guard.original.is_none() {
        guard.original = Some(form.clone());
    }
    form.price.clear();
    form.qty.clear();
    form.set_symbol(code.to_string());
    guard.left = Some(form.clone());
}

/// Gives the form back at the end: whole, when the player had a price or a quantity in it and has
/// not touched it since; else it stays as it is.
fn restore_form(app: &mut ChanApp) {
    let guard = std::mem::take(&mut app.explain.guard);
    let (Some(original), false) = (guard.original, guard.touched) else {
        return;
    };
    let form = &mut app.trading.order_form;
    if guard.left.as_ref().is_some_and(|left| !same(left, form)) || !filled(&original) {
        return;
    }
    *form = original;
    form.close_suggestions();
}

/// The names the reply may name symbols by: the instrument book, and the symbols she keeps an eye on.
fn vocabulary(app: &ChanApp) -> Vocabulary {
    let book = app
        .trading
        .instruments
        .set()
        .map(|set| set.items.iter().map(|i| Named::new(&i.symbol, &i.name)).collect())
        .unwrap_or_default();
    let chart = app.trading.chart_symbol().map(str::to_string);
    let attention = app
        .chan
        .attention()
        .into_iter()
        .map(|a| a.symbol)
        .chain(chart)
        .filter_map(|s| app.trading.instruments.name(&s).map(|n| Named::new(&s, n)))
        .collect();
    Vocabulary { book, attention }
}

fn has_bars(app: &ChanApp, symbol: &str) -> bool {
    app.chan.feed.bars_of(symbol).is_some_and(|c| !c.bars.is_empty())
}

/// What one symbol's sheet needs besides its bars.
struct Held {
    symbol: String,
    name: Option<String>,
    cost: Option<Price>,
    orders: Vec<Price>,
    lines: Vec<(Price, String)>,
}

/// The sheet of `symbols` as of `at_us`, and the last price of each of them that has bars.
fn sheet_of(app: &ChanApp, symbols: &[String], at_us: u64) -> (Sheet, Vec<(String, Price)>) {
    let held: Vec<Held> = symbols
        .iter()
        .filter(|s| has_bars(app, s))
        .map(|symbol| Held {
            symbol: symbol.clone(),
            name: app.trading.instruments.name(symbol).map(str::to_string),
            cost: app
                .chan
                .view
                .as_ref()
                .and_then(|v| v.holding(symbol))
                .and_then(|h| h.avg_cost),
            orders: app.chan.view.as_ref().map_or_else(Vec::new, |v| {
                v.orders
                    .iter()
                    .filter(|o| &o.symbol == symbol && o.is_open())
                    .filter_map(|o| o.price)
                    .collect()
            }),
            lines: app
                .chan
                .drawings
                .drawings()
                .iter()
                .filter(|d| &d.symbol == symbol && d.group.is_none() && !d.hidden)
                .filter_map(|d| match d.shape {
                    Geometry::HLine { price } => Some((price, d.name.clone())),
                    _ => None,
                })
                .collect(),
        })
        .collect();
    let mut inputs = Vec::new();
    let mut last = Vec::new();
    for h in &held {
        let Some(state) = app.chan.feed.bars_of(&h.symbol) else {
            continue;
        };
        if let Some(bar) = state.bars.last() {
            last.push((h.symbol.clone(), bar.close));
        }
        inputs.push(Inputs {
            symbol: &h.symbol,
            name: h.name.as_deref(),
            bars: &state.bars,
            vp: &app.trading.chart_view.vp,
            tone: &app.trading.chart_view.tone,
            cost: h.cost,
            orders: &h.orders,
            lines: &h.lines,
        });
    }
    (sheet::build(at_us, &inputs), last)
}

/// Tells the player what an explanation drew: one line in the messages and in the day's journal.
fn tell_drawn(app: &mut ChanApp, drawn: &[(String, usize)]) {
    let total: usize = drawn.iter().map(|(_, n)| n).sum();
    if total == 0 {
        return;
    }
    let items: Vec<String> = drawn
        .iter()
        .map(|(symbol, n)| {
            let name = app.trading.instruments.name(symbol).unwrap_or(symbol);
            fill(ZH.explain_summary_item, &[name, &n.to_string()])
        })
        .collect();
    let text = fill(
        ZH.explain_summary,
        &[&total.to_string(), &items.join(ZH.explain_summary_join)],
    );
    let wall = now_us();
    app.chan.messages.push(Message::new(wall, Speaker::Chan, text.clone()));
    if let (Some(ws), Some(day)) = (app.chan.workspace.as_ref(), shanghai_day(wall)) {
        if let Err(e) = journal::append(ws, day, &journal::line(&hhmm(wall), &text)) {
            tracing::warn!("chan.explain: journal.failed err=\"{e}\"");
        }
    }
}

/// Gives her the face of `mood`: the faces the tools of the model make for the first three, and the
/// thinking loop held for a few seconds for the last, which no tool makes.
fn show_mood(app: &mut ChanApp, mood: Mood) {
    match mood {
        Mood::Happy => app.character.express(EmotionEvent::ProfitExit { r: 0.0, streak: 0 }),
        Mood::Worried => app.character.express(EmotionEvent::StopOut),
        Mood::Surprised => app.character.express(EmotionEvent::Surprised(SurpriseCause::Gap)),
        Mood::Thinking => app.character.hold_thinking(),
    }
}

/// Carries out what the player asked for.
fn carry_out(app: &mut ChanApp, effects: Vec<Effect>) {
    for effect in effects {
        match effect {
            Effect::PickSymbol(code) => pick_symbol(app, &code),
            Effect::Face(mood) => show_mood(app, mood),
            Effect::Draw { symbol, step, draws } => draw(app, &symbol, step, draws),
            Effect::Again(refs) => {
                let made = app.explain.current.as_ref().map(|r| &r.made);
                app.explain.emphasis = refs
                    .iter()
                    .filter_map(|r| made?.get(&(r.step, r.draw)).copied())
                    .collect();
                app.explain.emphasis_step = app.explain.player.bubble().map(|b| b.index);
            }
            Effect::Point { symbol, price } => {
                let since_us = app.explain.now();
                app.explain.point = Some(PointAsk {
                    symbol,
                    price,
                    step: app.explain.player.bubble().map(|b| b.index),
                    since_us,
                    band: None,
                });
            }
            Effect::Finished(end) => finish(app, end),
        }
    }
}

/// Makes the drawings of one sentence in the reply's group; one the store refuses (a limit is
/// reached) is left out.
fn draw(app: &mut ChanApp, symbol: &str, step: usize, draws: Vec<Planned>) {
    let Some(group) = app.explain.current.as_ref().map(|r| r.reply_us) else {
        return;
    };
    let wall = now_us();
    let mut ids = Vec::new();
    for (index, planned) in draws.into_iter().enumerate() {
        let item = GroupedDrawing {
            symbol: symbol.to_string(),
            shape: planned.shape,
            style: planned.style,
            show_price: planned.show_price,
            name: planned.name,
        };
        match app.chan.drawings.create_in_group(group, item, wall) {
            Ok(Applied::Created { id, .. }) => {
                ids.push(id);
                if let Some(run) = app.explain.current.as_mut() {
                    run.made.insert((step, index), id);
                    match run.drawn.iter_mut().find(|(s, _)| s == symbol) {
                        Some((_, n)) => *n += 1,
                        None => run.drawn.push((symbol.to_string(), 1)),
                    }
                }
            }
            Ok(_) => {}
            Err(e) => tracing::info!("chan.explain: draw.skipped err=\"{e:?}\""),
        }
    }
    app.explain.emphasis = ids;
    app.explain.emphasis_step = Some(step);
}

/// The explanation is over: the form is given back, what was drawn is told, a scene nobody wanted
/// is forgotten.
fn finish(app: &mut ChanApp, end: End) {
    let run = app.explain.current.take();
    restore_form(app);
    app.explain.wanted.clear();
    app.explain.emphasis.clear();
    app.explain.emphasis_step = None;
    let Some(run) = run else {
        return;
    };
    if end == End::Declined && run.created && run.drawn.is_empty() {
        app.chan.explains.remove(run.reply_us);
    }
    if end == End::Done && run.records {
        app.chan.explains.set_finished(run.reply_us);
    }
    tell_drawn(app, &run.drawn);
}

/// Forgets everything of an explanation without a word: another account, or none.
fn reset(app: &mut ChanApp) {
    let stage = &mut app.explain;
    stage.player.reset();
    stage.scripts.cancel(&mut app.brain);
    stage.current = None;
    stage.guard = FormGuard::default();
    stage.wanted.clear();
    stage.emphasis.clear();
    stage.emphasis_step = None;
    stage.point = None;
    stage.bubble = None;
}

/// Starts the explanation of the reply written at `reply_us`: whatever is on ends first, the
/// drawings of another explanation are put away, the drawings of an earlier go at this one are
/// dropped, and the steps are the ones kept for the reply when the model wrote them, else a script is
/// asked for.
pub fn start(app: &mut ChanApp, reply_us: u64) {
    begin(app, reply_us, None);
}

/// Like [`start`], but the model is always asked for a new script, of the `length` said. The scene
/// kept for the reply is replaced when a script comes back and stays as it is when none does.
pub fn start_again(app: &mut ChanApp, reply_us: u64, length: Length) {
    begin(app, reply_us, Some(length));
}

fn begin(app: &mut ChanApp, reply_us: u64, again: Option<Length>) {
    if !app.trading.is_logged_in() {
        return;
    }
    let Some(context) = app.brain.reply_context(reply_us) else {
        return;
    };
    stop(app);
    let now = app.explain.now();
    app.chan.drawings.set_hide_all(false);
    put_away_others(app, reply_us);
    app.chan.drawings.take_group(reply_us);
    app.chan.explains.take_kept(reply_us);
    let effects = app.explain.player.prepare(now);
    carry_out(app, effects);
    let scene = app.chan.explains.get(reply_us);
    let existing = scene.is_some();
    let stored = scene
        .filter(|s| again.is_none() && s.source == Source::Ai)
        .map(|s| s.steps.clone())
        .filter(|steps| !steps.is_empty());
    app.explain.current = Some(Run {
        reply_us,
        reply: context.reply,
        player: context.player.unwrap_or_default(),
        phase: RunPhase::Gathering { since_us: now },
        created: !existing,
        length: again.unwrap_or_default(),
        records: true,
        names: None,
        made: BTreeMap::new(),
        drawn: Vec::new(),
    });
    match stored {
        Some(steps) => launch(app, Launch::Kept, steps, None, now),
        None => gather(app, now),
    }
}

/// Ends the explanation that is on, if there is one.
pub fn stop(app: &mut ChanApp) {
    let now = app.explain.now();
    app.explain.scripts.cancel(&mut app.brain);
    let effects = app.explain.player.stop(now);
    carry_out(app, effects);
    if app.explain.current.is_some() {
        finish(app, End::Stopped);
    }
}

/// Pauses the explanation, for what the player did; nothing happens when none is being said.
pub fn pause_by(app: &mut ChanApp, by: PauseBy) {
    let now = app.explain.now();
    app.explain.player.pause(now, by);
}

/// Where the steps that begin to play come from.
#[derive(Clone, Copy)]
enum Launch {
    /// The scene kept for the reply
    Kept,
    /// A script that was just asked for
    New(Source),
}

/// Begins to play `steps`. A script that was just asked for is kept as the reply's scene (without the
/// `notice`, which is said before the steps and belongs to this go alone), unless it is the reply's
/// own text and the reply has a scene already: that one stays. The player is asked whether to put the
/// form away when it holds something.
fn launch(app: &mut ChanApp, from: Launch, steps: Vec<Step>, notice: Option<String>, now: u64) {
    let Some(run) = app.explain.current.as_mut() else {
        return;
    };
    run.phase = RunPhase::Playing;
    let reply_us = run.reply_us;
    app.explain.wanted.clear();
    if steps.is_empty() {
        app.chan
            .messages
            .push(Message::new(now_us(), Speaker::System, ZH.explain_nothing));
    } else if let Launch::New(source) = from {
        let has_scene = app.chan.explains.get(reply_us).is_some();
        if has_scene && source == Source::Local {
            if let Some(run) = app.explain.current.as_mut() {
                run.records = false;
            }
        } else {
            app.chan.explains.insert(Scene {
                reply_us,
                made_us: now_us(),
                source,
                steps: steps.clone(),
                kept: Vec::new(),
                finished: false,
            });
        }
    }
    let ask = holds_something(app);
    track_form(app);
    let seen = Seen::of(app);
    let played = match notice {
        Some(text) if !steps.is_empty() => with_notice(&steps, &text),
        _ => steps,
    };
    let effects = app.explain.player.begin(now, played, ask, &seen.view());
    carry_out(app, effects);
}

/// The names symbols are found by and the symbols the run's texts name; found the first time and
/// kept for the whole run, since the instrument book is thousands of names long.
fn names_of(app: &mut ChanApp) -> Option<()> {
    if app.explain.current.as_ref()?.names.is_some() {
        return Some(());
    }
    let vocabulary = vocabulary(app);
    let run = app.explain.current.as_mut()?;
    let named = vocabulary.mentioned(&[&run.reply, &run.player]);
    run.names = Some(Names { vocabulary, named });
    Some(())
}

/// What the player's own latest lines of the chat say, for the words they know.
fn player_lines(app: &ChanApp) -> Vec<String> {
    let mut lines: Vec<String> = app
        .brain
        .lines
        .iter()
        .rev()
        .filter(|l| l.who == Who::Player)
        .take(PLAYER_LINES_READ)
        .map(|l| l.text.clone())
        .collect();
    lines.reverse();
    lines
}

/// The symbol the chart shows, with its name, as a prompt writes it.
fn chart_label(app: &ChanApp) -> Option<String> {
    let symbol = app.trading.chart_symbol()?;
    Some(match app.trading.instruments.name(symbol) {
        Some(name) => format!("{symbol} {name}"),
        None => symbol.to_string(),
    })
}

/// Waits for the bars of the symbols the reply names, then asks for the script, then plays what
/// comes.
fn gather(app: &mut ChanApp, now: u64) {
    let Some(run) = app.explain.current.as_ref() else {
        return;
    };
    let (reply_us, phase) = (run.reply_us, run.phase);
    if let RunPhase::Gathering { since_us } = phase {
        if names_of(app).is_none() {
            return;
        }
        let named = match app.explain.current.as_ref().and_then(|r| r.names.as_ref()) {
            Some(names) => names.named.clone(),
            None => return,
        };
        let missing: Vec<String> = named.iter().filter(|s| !has_bars(app, s)).cloned().collect();
        if !missing.is_empty() && now.saturating_sub(since_us) < DATA_WAIT_US {
            app.explain.wanted = missing;
            return;
        }
        let (sheet, last_prices) = sheet_of(app, &named, reply_us);
        let known = words::known(&app.chan.explains.told(), &player_lines(app));
        let (chart, user_md, style_md) = (chart_label(app), app.chan.user_md(), app.chan.explain_md());
        let effort = app.chan.config.explain.effort;
        let Some(run) = app.explain.current.as_mut() else {
            return;
        };
        let vocabulary = run.names.take().map(|n| n.vocabulary).unwrap_or_default();
        let request = ScriptRequest {
            reply_us,
            reply: run.reply.clone(),
            player: run.player.clone(),
            vocabulary,
            sheet,
            last_prices,
            named,
            chart,
            wall_us: now_us(),
            known,
            user_md,
            style_md,
            length: run.length,
            effort,
        };
        run.phase = RunPhase::Asked;
        app.explain.wanted.clear();
        app.explain.scripts.ask(&mut app.brain, request);
    }
    if let ScriptAnswer::Ready { source, steps, notice } = app.explain.scripts.poll(&mut app.brain, reply_us) {
        launch(app, Launch::New(source), steps, notice, now);
    }
}

/// The emphasis of a sentence ends with it.
fn drop_stale_emphasis(app: &mut ChanApp) {
    let stage = &mut app.explain;
    if stage.emphasis.is_empty() {
        return;
    }
    let now_step = stage.player.bubble().map(|b| b.index);
    if stage.emphasis_step != now_step {
        stage.emphasis.clear();
        stage.emphasis_step = None;
    }
}

/// The band of the chart, from the top, that the price `price` is in, one of ten; `None` for a price
/// the plot does not show.
fn band_of_price(projection: &Projection, chart: Rect, price: f64) -> Option<u8> {
    let [_, top, _, bottom] = projection.plot;
    let span = projection.hi - projection.lo;
    if !(price >= projection.lo && price <= projection.hi) || span <= 0.0 || bottom <= top {
        return None;
    }
    let y = bottom - ((price - projection.lo) / span) as f32 * (bottom - top);
    point::band_of(
        Some(chart),
        Some(Pos2::new(chart.center().x, y.clamp(chart.top(), chart.bottom()))),
    )
}

/// Has her hand point at the price the sentence that is on asked for, wherever the chart shows it by
/// now, and takes it down when no sentence that is on asks for one or the chart is turned to another
/// symbol. A price the plot does not show is not pointed at until it does; one that leaves the plot
/// is pointed at where it was.
fn keep_pointing(app: &mut ChanApp) {
    let on = app.explain.player.bubble().map(|b| b.index);
    app.explain.point.take_if(|ask| ask.step != on);
    if let Some(ask) = app.explain.point.as_mut() {
        ask.band = if app.trading.chart_symbol() == Some(ask.symbol.as_str()) {
            app.trading
                .chart_objects
                .projection()
                .filter(|p| p.symbol == ask.symbol)
                .zip(app.explain.spots.chart)
                .and_then(|(projection, chart)| band_of_price(projection, chart, ask.price))
                .or(ask.band)
        } else {
            None
        };
    }
    match app.explain.point.as_ref().and_then(|ask| ask.band) {
        Some(band) => app.character.point_at(band),
        None => app.character.stop_pointing(),
    }
}

/// Whether the stage is still looking for where the price her hand is to point at is on the chart.
fn seeks_point(app: &ChanApp, now: u64) -> bool {
    app.explain
        .point
        .as_ref()
        .is_some_and(|ask| ask.band.is_none() && now.saturating_sub(ask.since_us) < POINT_WAIT_US)
}

/// One frame of the stage: what the player did to the form, the wait for a script, the player's
/// clock, what it asks for, and the next frame it needs.
pub fn frame(app: &mut ChanApp, ctx: &Context, wall_us: u64) {
    // Another account, or none, finds nothing of an explanation left; while logged out and idle the
    // stage costs a comparison.
    let other = app.explain.account.as_deref() != app.chan.account();
    if other || (app.explain.is_busy() && !app.trading.is_logged_in()) {
        reset(app);
        app.explain.account = app.chan.account().map(str::to_string);
    }
    // She does not start a line of her own in the middle of an explanation.
    app.brain.hold_proactive = app.explain.is_busy();
    if !app.trading.is_logged_in() || (!app.explain.player.is_active() && app.explain.current.is_none()) {
        app.explain.point = None;
        app.character.stop_pointing();
        return;
    }
    let now = app.explain.clock.unwrap_or(wall_us);
    app.explain.player.set_speed(app.chan.config.explain.speed);
    watch_form(app, ctx, now);
    let waiting = |app: &ChanApp| {
        app.explain
            .current
            .as_ref()
            .is_some_and(|r| r.phase != RunPhase::Playing)
    };
    if waiting(app) {
        gather(app, now);
    }
    let seen = Seen::of(app);
    let effects = app.explain.player.tick(now, &seen.view());
    carry_out(app, effects);
    drop_stale_emphasis(app);
    keep_pointing(app);
    let wake = app.explain.player.next_wake_us(now).map(|at| at.saturating_sub(now));
    let wake = match (wake, waiting(app)) {
        (Some(w), true) => Some(w.min(GATHER_POLL_US)),
        (None, true) => Some(GATHER_POLL_US),
        (w, false) => w,
    };
    let wake = match (wake, seeks_point(app, now)) {
        (Some(w), true) => Some(w.min(POINT_POLL_US)),
        (None, true) => Some(POINT_POLL_US),
        (w, false) => w,
    };
    if let Some(us) = wake {
        ctx.request_repaint_after(Duration::from_micros(us.max(1)));
    }
    let player = &app.explain.player;
    if player.is_playing() && player.paused().is_none() {
        app.character.chatting = true;
    }
}

/// Called when the player asks to go on or to move on after they took the form: asks whether to
/// put it away again when it holds something (`true`: asked, nothing else is done), else keeps an
/// eye on the form as it is now.
fn take_over_again(app: &mut ChanApp, now: u64) -> bool {
    if !app.explain.guard.touched {
        return false;
    }
    if holds_something(app) {
        let player = &mut app.explain.player;
        if player.paused().is_none() {
            player.pause(now, PauseBy::Form);
        }
        player.ask(now);
        return true;
    }
    track_form(app);
    false
}

/// The line the program adds to a question the player sends in the middle of an explanation: the
/// sentence that is on, which is where the explanation stands once the question is sent, since
/// sending it holds the explanation. `None` when no sentence is on, or the explanation is over.
pub fn follow_up(app: &ChanApp) -> Option<String> {
    let bubble = app.explain.player.bubble().filter(|b| !b.ended)?;
    Some(fill(ZH.explain_follow_up, &[bubble.text]))
}

/// What the player asked of the speech bubble.
pub fn act(app: &mut ChanApp, act: Act) {
    let now = app.explain.now();
    let effects = match act {
        Act::End => {
            stop(app);
            return;
        }
        Act::Yes => {
            track_form(app);
            let seen = Seen::of(app);
            app.explain.player.answer(now, true, &seen.view())
        }
        Act::No => {
            let seen = Seen::of(app);
            app.explain.player.answer(now, false, &seen.view())
        }
        Act::Prev | Act::Next => {
            if take_over_again(app, now) {
                return;
            }
            let seen = Seen::of(app);
            if act == Act::Prev {
                app.explain.player.prev(now, &seen.view())
            } else {
                app.explain.player.next(now, &seen.view())
            }
        }
        Act::Toggle => {
            if app.explain.player.paused().is_none() {
                app.explain.player.pause(now, PauseBy::Player);
                return;
            }
            if take_over_again(app, now) {
                return;
            }
            let seen = Seen::of(app);
            app.explain.player.resume(now, &seen.view())
        }
    };
    carry_out(app, effects);
}

/// Takes the drawings of `group` off the chart and keeps them with its scene, where they wait to be
/// shown again; how many were taken. A group with no scene is left on the chart, since nothing would
/// keep it.
pub fn put_away(app: &mut ChanApp, group: u64) -> usize {
    let taken = app.chan.drawings.take_group(group);
    let count = taken.len();
    if count == 0 {
        return 0;
    }
    let mut kept = app.chan.explains.take_kept(group);
    kept.extend(taken);
    if app.chan.explains.set_kept(group, kept.clone()) {
        count
    } else {
        app.chan.drawings.put_group(kept);
        0
    }
}

/// Puts away every group on the chart but `keep`.
pub fn put_away_others(app: &mut ChanApp, keep: u64) {
    for group in app.chan.drawings.groups() {
        if group != keep {
            put_away(app, group);
        }
    }
}

/// Puts away every group on the chart.
pub fn put_away_all(app: &mut ChanApp) {
    for group in app.chan.drawings.groups() {
        put_away(app, group);
    }
}

/// Puts the drawings of `group` back on the chart, as they were, after any other group went away;
/// what does not fit under the limits stays with the scene.
pub fn show_group(app: &mut ChanApp, group: u64) {
    put_away_others(app, group);
    let kept = app.chan.explains.take_kept(group);
    if kept.is_empty() {
        return;
    }
    let refused = app.chan.drawings.put_group(kept);
    if !refused.is_empty() {
        app.chan.explains.set_kept(group, refused);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_forms_are_the_same_when_what_the_player_types_and_picks_is() {
        let mut a = OrderForm {
            symbol: "600036".into(),
            ..OrderForm::default()
        };
        let mut b = a.clone();
        assert!(same(&a, &b));
        b.suggesting = true;
        b.highlight = 3;
        b.qty_symbol = Some("600036".into());
        assert!(same(&a, &b), "the window's own flags do not count");
        b.price = "24.5".into();
        a.price = "24.50".into();
        assert!(same(&a, &b), "a price written out with two decimals is the same price");
        a.price.clear();
        for change in [
            |f: &mut OrderForm| f.price = "24.50".into(),
            |f: &mut OrderForm| f.qty = "1".into(),
            |f: &mut OrderForm| f.symbol = "600887".into(),
            |f: &mut OrderForm| f.side = kunlun_client::Side::Sell,
        ] {
            let mut c = a.clone();
            change(&mut c);
            assert!(!same(&a, &c));
        }
        assert!(!filled(&a));
        a.qty = " ".into();
        assert!(!filled(&a), "blanks are nothing");
        a.price = "1".into();
        assert!(filled(&a));
    }

    fn projection(lo: f64, hi: f64) -> Projection {
        Projection {
            symbol: "600036".to_string(),
            plot: [100.0, 40.0, 700.0, 440.0],
            axis: kunlun_trading_app::model::chart::DaysAxis::new(vec![20261209]),
            from: 0.0,
            px_per_minute: 1.0,
            lo,
            hi,
        }
    }

    #[test]
    fn a_price_is_in_the_band_of_the_chart_at_its_height_and_none_off_the_plot() {
        let chart = Rect::from_min_max(Pos2::new(60.0, 30.0), Pos2::new(760.0, 530.0));
        let p = projection(10.0, 20.0);
        // The chart is 500 high, a band is 50: the plot's top is y 40, in band 1; its bottom, y 440,
        // is in band 9 (the plot leaves room for the time axis below it).
        assert_eq!(band_of_price(&p, chart, 20.0), Some(1));
        assert_eq!(band_of_price(&p, chart, 19.5), Some(1));
        assert_eq!(band_of_price(&p, chart, 19.0), Some(2), "y 80 is the top of band 2");
        assert_eq!(
            band_of_price(&p, chart, 15.0),
            Some(5),
            "the middle of the plot is y 240"
        );
        assert_eq!(band_of_price(&p, chart, 10.0), Some(9));
        assert_eq!(band_of_price(&p, chart, 20.01), None, "above the plot");
        assert_eq!(band_of_price(&p, chart, 9.99), None, "below the plot");
        assert_eq!(band_of_price(&p, chart, f64::NAN), None);
        assert_eq!(
            band_of_price(&projection(5.0, 5.0), chart, 5.0),
            None,
            "a plot with no range"
        );
    }

    #[test]
    fn the_edge_of_a_head_is_where_the_line_to_the_target_leaves_it() {
        let head = Head {
            center: Pos2::new(100.0, 100.0),
            radii: Vec2::new(40.0, 20.0),
        };
        assert_eq!(head.edge_toward(Pos2::new(500.0, 100.0)), Pos2::new(140.0, 100.0));
        assert_eq!(head.edge_toward(Pos2::new(100.0, 0.0)), Pos2::new(100.0, 80.0));
        let diagonal = head.edge_toward(Pos2::new(200.0, 200.0));
        let d = diagonal - head.center;
        assert!(((d.x / 40.0).powi(2) + (d.y / 20.0).powi(2) - 1.0).abs() < 1e-4);
        assert!(d.x > 0.0 && d.y > 0.0);
        assert_eq!(head.edge_toward(head.center), head.center);
    }
}
