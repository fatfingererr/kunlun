//! The round driver: one frame at a time it takes what happened to the orders, finds what asks for a
//! round, starts a round when the schedule says so, reads her answer, carries the decision out and
//! feeds the results back into the next prompt. The model sits behind [`Mind`]: the AI link in the
//! window, a script in the tests. Nothing here sends an order itself; the sink the caller passes in
//! does, through the executor. An order goes out only for a decision of hers, or to cancel her
//! orders when a pause asks for it: no price is watched to sell for her.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use kunlun_client::{BarItem, OrdStatus, Price, Side};
use kunlun_trading_app::app::ChartView;
use kunlun_trading_app::model::chart::{bar_day, ChartIndicators};
use kunlun_trading_app::model::positions::shanghai_day;
use kunlun_trading_app::model::timefmt::time_of_day;

use super::clock::{hhmm, slot_time_us};
use super::decision::{self, Action, Decision};
use super::drawing_prompt;
use super::events::OrderEvent;
use super::executor::{skip_text, ExecCtx, ExecOutcome, Executor, OrderSink, Touched};
use super::journal;
use super::messages::{price_text, Message, Speaker};
use super::prompt::{assemble, PromptCtx, SymbolBrief, BARS_SHOWN, EVENTS_MAX};
use super::schedule::{Gates, Turn, TurnKind, DAY_CAP};
use super::settlement::{self, DaySettlement, ParamsView, SettleIn, JOURNAL_MARK};
use super::signals::{self, SignalParams};
use super::tags::{BuyCtx, PlayerFill, SellCtx, TagCfg};
use super::trades::ExitKind;
use super::triggers::{self, SymbolState, Trigger, TriggerInput, TriggerMemory};
use super::view::{AccountView, OrderView, Origin};
use super::ChanState;
use crate::brain::redact::Redactor;
use crate::brain::{Brain, DecisionResult};
use crate::character::params::ParamEvent;
use crate::character::rule::suggested_stop;
use crate::i18n::ZH;
use crate::workspace::WorkFile;

/// The least time between two unprompted lines to the player, in microseconds.
pub const PROACTIVE_GAP_US: u64 = 5 * 60 * 1_000_000;
/// Unprompted lines to the player a day at most.
pub const PROACTIVE_PER_DAY: u32 = 20;
/// How long a round may wait for an answer before it is given up, in microseconds.
pub const ACTIVE_MAX_US: u64 = 5 * 60 * 1_000_000;
/// Fatigue a round adds.
pub const FATIGUE_PER_TURN: f32 = 2.0;
/// The share of a day a first price move must be to count as a gap.
const GAP_FRACTION: f64 = 0.02;
/// Days back the pre-open round looks for the last journal.
const JOURNAL_LOOKBACK: u32 = 10;
/// The time of day the day is settled from, hour and minute in Shanghai time.
pub const SETTLE_AT: (u8, u8) = (15, 5);

/// What the round driver asks of the model.
pub trait Mind {
    /// Whether a decision round may start: connected and none runs.
    fn ready_to_decide(&self) -> bool;
    /// Starts round `id` of the Shanghai day `day` with the program's `prompt`; `false` when it
    /// cannot start.
    fn ask(&mut self, id: u64, day: u32, prompt: String) -> bool;
    /// The answer of a round that ended.
    fn answer(&mut self) -> Option<(u64, DecisionResult)>;
    /// Whether she may say something unprompted.
    fn ready_to_say(&self) -> bool;
    /// Tells her what happened so that she may say a line to the player; `false` when she cannot.
    fn say(&mut self, text: &str) -> bool;
}

impl Mind for Brain {
    fn ready_to_decide(&self) -> bool {
        self.can_decide()
    }

    fn ask(&mut self, id: u64, day: u32, prompt: String) -> bool {
        self.decide(id, day, prompt)
    }

    fn answer(&mut self) -> Option<(u64, DecisionResult)> {
        self.take_decision()
    }

    fn ready_to_say(&self) -> bool {
        self.can_chat() && !self.hold_proactive
    }

    fn say(&mut self, text: &str) -> bool {
        self.proactive(text)
    }
}

/// A model that answers from a script and sends nothing anywhere.
#[derive(Default)]
pub struct ScriptedMind {
    /// The answers to give, in order; a round with none waits
    pub replies: VecDeque<DecisionResult>,
    /// The rounds asked: number, day, prompt
    pub asked: Vec<(u64, u32, String)>,
    /// What she was told to say something about
    pub told: Vec<String>,
    /// Whether she is connected
    pub offline: bool,
    /// Whether the chat is busy
    pub chat_busy: bool,
    pending: Option<u64>,
}

impl ScriptedMind {
    /// A connected model with no answers yet.
    pub fn new() -> Self {
        ScriptedMind::default()
    }

    /// Adds an answer that holds `block` and `say`.
    pub fn reply(&mut self, block: &str, say: &str) {
        self.replies
            .push_back(Ok(format!("<decision>\n{block}\n</decision>\n{say}")));
    }
}

impl Mind for ScriptedMind {
    fn ready_to_decide(&self) -> bool {
        !self.offline && self.pending.is_none()
    }

    fn ask(&mut self, id: u64, day: u32, prompt: String) -> bool {
        if !self.ready_to_decide() {
            return false;
        }
        self.asked.push((id, day, prompt));
        self.pending = Some(id);
        true
    }

    fn answer(&mut self) -> Option<(u64, DecisionResult)> {
        let id = self.pending?;
        let reply = self.replies.pop_front()?;
        self.pending = None;
        Some((id, reply))
    }

    fn ready_to_say(&self) -> bool {
        !self.offline && !self.chat_busy
    }

    fn say(&mut self, text: &str) -> bool {
        if !self.ready_to_say() {
            return false;
        }
        self.told.push(text.to_string());
        true
    }
}

/// A scripted model that the caller keeps a handle to, to queue answers and read what was asked
/// after the window took it.
#[derive(Clone, Default)]
pub struct SharedMind(pub std::sync::Arc<std::sync::Mutex<ScriptedMind>>);

impl SharedMind {
    /// Runs `f` on the script.
    pub fn with<T>(&self, f: impl FnOnce(&mut ScriptedMind) -> T) -> T {
        match self.0.lock() {
            Ok(mut m) => f(&mut m),
            Err(poisoned) => f(&mut poisoned.into_inner()),
        }
    }
}

impl Mind for SharedMind {
    fn ready_to_decide(&self) -> bool {
        self.with(|m| m.ready_to_decide())
    }

    fn ask(&mut self, id: u64, day: u32, prompt: String) -> bool {
        self.with(|m| m.ask(id, day, prompt))
    }

    fn answer(&mut self) -> Option<(u64, DecisionResult)> {
        self.with(|m| m.answer())
    }

    fn ready_to_say(&self) -> bool {
        self.with(|m| m.ready_to_say())
    }

    fn say(&mut self, text: &str) -> bool {
        self.with(|m| m.say(text))
    }
}

/// How often she may speak unprompted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProactiveGate {
    last_us: Option<u64>,
    day: u32,
    count: u32,
}

impl ProactiveGate {
    /// Whether she may speak at `now_us` of the Shanghai day `day`.
    pub fn allow(&self, now_us: u64, day: u32) -> bool {
        let count = if self.day == day { self.count } else { 0 };
        count < PROACTIVE_PER_DAY && self.last_us.is_none_or(|t| now_us >= t + PROACTIVE_GAP_US)
    }

    /// Notes that she spoke.
    pub fn note(&mut self, now_us: u64, day: u32) {
        if self.day != day {
            self.day = day;
            self.count = 0;
        }
        self.count += 1;
        self.last_us = Some(now_us);
    }
}

/// What the driver is given of the window each frame.
pub struct StepIn<'a> {
    /// The time
    pub now_us: u64,
    /// The zone times are shown in
    pub tz: &'a str,
    /// How the chart is set, for the volume profile and the volume tones
    pub chart: &'a ChartView,
    /// The filter every prompt passes
    pub redactor: &'a Redactor,
    /// The short name of a symbol
    pub names: &'a dyn Fn(&str) -> Option<String>,
    /// The symbol the chart shows
    pub chart_symbol: Option<&'a str>,
}

/// What a frame of the driver asks of the window.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct StepOut {
    /// Events for her parameters and her face
    pub events: Vec<ParamEvent>,
}

/// A round that waits for her answer.
#[derive(Debug, Clone)]
struct Active {
    id: u64,
    kind: TurnKind,
    day: u32,
    chain_left: u8,
    started_us: u64,
    /// What she wrote outside the blocks, for the journal of a review
    notes: Vec<String>,
}

/// What a symbol's bars were read from, so that they are read again only when it changed.
type BarsKey = (usize, i64, bool, i64, u8, bool, u32);

/// What is known of a symbol from its bars.
#[derive(Debug, Clone)]
struct Cached {
    key: BarsKey,
    state: SymbolState,
    brief: SymbolBrief,
}

/// The day's rounds and what they are doing.
#[derive(Default)]
pub struct Turns {
    /// When the rounds start
    pub scheduler: super::schedule::Scheduler,
    /// How often she may speak unprompted
    pub gate: ProactiveGate,
    /// Her open and queued orders are to be cancelled at the next frame
    pub cancel_hers_pending: bool,
    triggers: TriggerMemory,
    active: Option<Active>,
    next_id: u64,
    cache: BTreeMap<String, Cached>,
    own_cancels: BTreeSet<u64>,
    recapped_day: u32,
    to_say: Vec<String>,
    /// The decision rounds asked, for the log and the tests
    pub rounds_asked: u32,
}

/// The price as a number for comparing distances.
fn number(p: Price) -> f64 {
    p.mantissa as f64 / 10f64.powi(i32::from(p.scale))
}

/// Whether the day's first bar opened 2% or more from the close before.
fn gap_of(bars: &[BarItem], prev_close: Option<Price>, today: u32) -> bool {
    let Some(last) = bars.last() else {
        return false;
    };
    if bar_day(last.bar_end_us) != today {
        return false;
    }
    let Some(first) = bars.iter().position(|b| bar_day(b.bar_end_us) == today) else {
        return false;
    };
    let before = if first > 0 {
        Some(bars[first - 1].close)
    } else {
        prev_close
    };
    let Some(before) = before.map(number).filter(|b| *b > 0.0) else {
        return false;
    };
    ((number(bars[first].open) - before) / before).abs() >= GAP_FRACTION
}

/// The close before the first bar of the last bar's day, else `fallback`.
fn prev_close_of(bars: &[BarItem], fallback: Option<Price>) -> Option<Price> {
    let day = bars.last().map(|b| bar_day(b.bar_end_us))?;
    let first = bars.iter().position(|b| bar_day(b.bar_end_us) == day)?;
    if first > 0 {
        Some(bars[first - 1].close)
    } else {
        fallback
    }
}

/// The text of a decision for the journal.
fn summary(d: &Decision, outcome: &ExecOutcome, say: &str) -> String {
    let mut text = d.action.word().to_string();
    if let Some(s) = &d.symbol {
        text.push(' ');
        text.push_str(s);
    }
    if let Some(q) = d.qty {
        text.push_str(&format!(" {q}"));
    }
    if let Some(i) = d.order_id {
        text.push_str(&format!(" #{i}"));
    }
    match outcome {
        ExecOutcome::Skipped(r) => text.push_str(&format!("（没有执行：{}）", skip_text(*r))),
        ExecOutcome::SendFailed(e) => text.push_str(&format!("（送单失败：{e}）")),
        _ => {}
    }
    if !say.is_empty() {
        text.push_str(&format!("｜{say}"));
    }
    text
}

/// The line that tells the model what a decision came to, when the round goes on.
fn result_line(d: &Decision, outcome: &ExecOutcome) -> String {
    let what = format!("{} {}", d.action.word(), d.symbol.as_deref().unwrap_or(""));
    match outcome {
        ExecOutcome::Sent { .. } => format!("{} 已送出", what.trim()),
        ExecOutcome::StateChanged => format!("{} 已记录", what.trim()),
        ExecOutcome::Held => "观望".to_string(),
        ExecOutcome::Skipped(r) => format!("{} 被拦下：{}", what.trim(), skip_text(*r)),
        ExecOutcome::SendFailed(e) => format!("{} 送单失败：{e}", what.trim()),
    }
}

/// The day before `day` (`YYYYMMDD`) `back` days.
fn days_before(day: u32, back: u32) -> Option<u32> {
    let date = journal::date_of(day)?.checked_sub_days(chrono::Days::new(u64::from(back)))?;
    use chrono::Datelike;
    u32::try_from(date.year())
        .ok()
        .map(|y| y * 10_000 + date.month() * 100 + date.day())
}

impl Turns {
    /// Whether a decision round waits for her answer.
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// The kind of the decision round that waits for her answer.
    pub fn active_kind(&self) -> Option<super::schedule::TurnKind> {
        self.active.as_ref().map(|a| a.kind)
    }

    /// The rules that hold on the last completed bar of the symbols read, one line each.
    pub fn signal_lines(&self) -> Vec<String> {
        self.cache
            .values()
            .flat_map(|c| c.state.signals.iter().map(|s| s.text.clone()))
            .collect()
    }

    /// Rounds started today.
    pub fn turns_today(&self) -> u32 {
        self.scheduler.turns_today()
    }

    fn next_round(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Reads the bars of `symbol` again when they changed since the last read.
    fn refresh(&mut self, chan: &ChanState, symbol: &str, held: bool, day: u32, input: &StepIn<'_>) {
        let Some(state) = chan.feed.bars_of(symbol) else {
            self.cache.remove(symbol);
            return;
        };
        let bars = &state.bars;
        let Some(last) = bars.last() else {
            self.cache.remove(symbol);
            return;
        };
        let key: BarsKey = (
            bars.len(),
            last.bar_end_us,
            last.is_final,
            last.close.mantissa,
            last.close.scale,
            held,
            day,
        );
        if self.cache.get(symbol).is_some_and(|c| c.key == key) {
            return;
        }
        let ind = ChartIndicators::of(bars, &input.chart.vp, &input.chart.tone);
        let (l1, l0) = ind.as_ref().map_or((None, None), signals::levels);
        let found = ind.as_ref().map_or_else(Vec::new, |i| {
            signals::detect(symbol, bars, i, held, &SignalParams::default())
        });
        let tones: Vec<_> = ind.as_ref().map_or_else(Vec::new, |i| i.tones.clone());
        let breakout_bar = ind.as_ref().and_then(|i| signals::breakout(bars, &i.tones));
        let from = bars.len().saturating_sub(BARS_SHOWN);
        let brief = SymbolBrief {
            symbol: symbol.to_string(),
            name: (input.names)(symbol),
            last: Some(last.close),
            prev_close: prev_close_of(bars, state.prev_close),
            bars: bars[from..].to_vec(),
            tones: if tones.len() == bars.len() {
                tones[from..].to_vec()
            } else {
                Vec::new()
            },
            l1,
            l0,
            signals: found.clone(),
        };
        let state = SymbolState {
            symbol: symbol.to_string(),
            signals: found,
            gap: gap_of(bars, state.prev_close, day),
            breakout_bar,
        };
        self.cache.insert(symbol.to_string(), Cached { key, state, brief });
    }

    /// Takes the order events of the frame: her lots, her parameters and what to tell the player.
    fn take_events(
        &mut self,
        chan: &mut ChanState,
        view: &AccountView,
        events: &[OrderEvent],
        input: &StepIn<'_>,
        out: &mut StepOut,
    ) {
        let now_us = input.now_us;
        for event in events {
            match event {
                OrderEvent::Fill { order, qty, price } => {
                    chan.sounds.extend(crate::sound::sound_for_order(event));
                    let Some(price) = (*price).or(order.avg_px) else {
                        tracing::warn!("chan.turns: fill.without_price symbol={}", order.symbol);
                        continue;
                    };
                    if order.origin == Origin::Player {
                        self.player_fill(chan, view, order, *qty, price, input, out);
                    }
                    match (order.side, order.origin) {
                        (Side::Buy, Origin::Chan) => {
                            let level = chan
                                .feed
                                .bars_of(&order.symbol)
                                .and_then(|s| ChartIndicators::of(&s.bars, &input.chart.vp, &input.chart.tone))
                                .as_ref()
                                .and_then(suggested_stop);
                            chan.trades
                                .on_buy_fill(&order.symbol, *qty, price, level, now_us, view.day);
                        }
                        (Side::Sell, origin) => {
                            let kind = if origin == Origin::Chan {
                                ExitKind::Manual
                            } else {
                                ExitKind::Other
                            };
                            let added = chan.watchlist.get(&order.symbol).and_then(|w| shanghai_day(w.added_us));
                            let c =
                                chan.trades
                                    .consume(&order.symbol, *qty, price, origin, kind, now_us, view.day, added);
                            for closed in &c.closed {
                                let r = closed.r.map_or(String::new(), |r| format!("｜{r:+.1}R"));
                                let text = format!(
                                    "【{}】{} {} {}｜{} {}{r}",
                                    ZH.msg_lot_closed, closed.symbol, closed.qty, ZH.shares, ZH.pnl, closed.pnl
                                );
                                let mut m = Message::new(now_us, Speaker::Chan, text);
                                m.symbol = Some(closed.symbol.clone());
                                chan.messages.push(m);
                            }
                            for (symbol, e) in c.events {
                                match e {
                                    ParamEvent::WatchPaidOff => chan.note_watch_hit(view.day),
                                    ParamEvent::PositionSoldByOther => {
                                        self.to_say.push(format!("你的持仓 {symbol} 被玩家或其他终端卖出了。"));
                                    }
                                    ParamEvent::StopOut => {
                                        self.to_say.push(format!("你的 {symbol} 这笔亏损卖出了。"));
                                    }
                                    _ => {}
                                }
                                out.events.push(e);
                            }
                        }
                        _ => {}
                    }
                }
                OrderEvent::Rejected { order, .. } if order.origin == Origin::Chan => {
                    out.events.push(ParamEvent::OrderRejected);
                    self.to_say.push(format!("你的 {} 委托被拒绝了。", order.symbol));
                }
                OrderEvent::Done { order }
                    if order.origin == Origin::Chan
                        && order.status == OrdStatus::Canceled
                        && order.order_id.is_some_and(|id| !self.own_cancels.contains(&id)) =>
                {
                    out.events.push(ParamEvent::OrderCancelledByOther);
                    self.to_say.push(format!("你的 {} 挂单被撤掉了。", order.symbol));
                }
                _ => {}
            }
        }
    }

    /// Takes a fill of an order the player sent: tags it against the bars, her decisions and the
    /// reference level of the symbol, and passes on the parameter events it makes.
    #[allow(clippy::too_many_arguments)]
    fn player_fill(
        &mut self,
        chan: &mut ChanState,
        view: &AccountView,
        order: &OrderView,
        qty: u64,
        price: Price,
        input: &StepIn<'_>,
        out: &mut StepOut,
    ) {
        let bars = chan
            .feed
            .bars_of(&order.symbol)
            .map(|s| s.bars.clone())
            .unwrap_or_default();
        let ind = ChartIndicators::of(&bars, &input.chart.vp, &input.chart.tone);
        let fill = PlayerFill {
            symbol: &order.symbol,
            side: order.side,
            qty,
            price,
            ts_us: input.now_us,
        };
        let cfg = TagCfg::default();
        let (tags, events) = match order.side {
            Side::Buy => {
                let ctx = BuyCtx {
                    bars: &bars,
                    developing_poc: ind.as_ref().and_then(|i| signals::levels(i).1).map(|l| l.poc),
                    decisions: chan.trades.decisions(),
                    account_cost: view.holding(&order.symbol).and_then(|h| h.avg_cost),
                };
                chan.player.on_buy(&fill, &ctx, &cfg)
            }
            Side::Sell => {
                let ctx = SellCtx {
                    bars: &bars,
                    decisions: chan.trades.decisions(),
                    level: ind.as_ref().and_then(suggested_stop),
                };
                chan.player.on_sell(&fill, &ctx, &cfg)
            }
        };
        tracing::info!(
            "chan.turns: player.fill symbol={} side={:?} tags={} events={}",
            order.symbol,
            order.side,
            tags.len(),
            events.len()
        );
        out.events.extend(events);
    }

    /// Cancels her open and queued orders when a pause asked for it.
    fn pause_orders(&mut self, chan: &mut ChanState, view: &AccountView, sink: &mut dyn OrderSink, now_us: u64) {
        if !self.cancel_hers_pending {
            return;
        }
        self.cancel_hers_pending = false;
        for o in view
            .orders
            .iter()
            .filter(|o| o.origin == Origin::Chan && o.is_open() && !o.cancel_sent)
        {
            if let Some(id) = o.order_id {
                self.own_cancels.insert(id);
            }
        }
        let mut ctx = ExecCtx {
            sink,
            view,
            watch: &mut chan.watchlist,
            origins: &mut chan.origins,
            trades: &mut chan.trades,
            messages: &mut chan.messages,
            now_us,
            paused: chan.pause.paused,
            turn: "pause",
        };
        if Executor::cancel_hers(&mut ctx) > 0 {
            chan.messages
                .push(Message::new(now_us, Speaker::System, ZH.msg_pause_cancelled));
        }
    }

    /// The prompt of `turn`.
    fn prompt_of(&mut self, chan: &ChanState, view: &AccountView, turn: &Turn, input: &StepIn<'_>) -> String {
        let attention = chan.attention();
        let reasons: BTreeSet<&str> = turn.reasons.iter().map(Trigger::symbol).collect();
        let mut order: Vec<&str> = attention.iter().map(|a| a.symbol.as_str()).collect();
        order.sort_by_key(|s| {
            if reasons.contains(s) {
                0
            } else if view.holding(s).is_some() {
                1
            } else {
                2
            }
        });
        let briefs: Vec<SymbolBrief> = order
            .iter()
            .filter_map(|s| self.cache.get(*s).map(|c| c.brief.clone()))
            .collect();
        let ws = chan.workspace.as_ref();
        let user_md = ws
            .and_then(|w| w.read(WorkFile::UserMd).ok().flatten())
            .unwrap_or_default();
        let all: Vec<&Message> = chan.messages.visible().collect();
        let recent: Vec<String> = all[all.len().saturating_sub(EVENTS_MAX)..]
            .iter()
            .map(|m| {
                let t = time_of_day(m.ts_us, input.tz);
                format!("{} {}：{}", t.get(..5).unwrap_or(&t), m.speaker.label(), m.text)
            })
            .collect();
        let yesterday = if turn.kind == TurnKind::PreOpen {
            ws.and_then(|w| {
                (1..=JOURNAL_LOOKBACK)
                    .filter_map(|n| days_before(view.day, n))
                    .map(|d| journal::recap(w, d))
                    .find(|r| !r.is_empty())
            })
            .unwrap_or_default()
        } else {
            String::new()
        };
        let settlement = chan
            .settlement
            .as_ref()
            .filter(|s| s.day == view.day)
            .map(|s| s.prompt_text())
            .unwrap_or_default();
        let drawing_symbols: Vec<String> = attention
            .iter()
            .map(|a| a.symbol.clone())
            .chain(input.chart_symbol.map(str::to_string))
            .collect();
        let drawings = drawing_prompt::section(
            &chan.drawings,
            &drawing_symbols,
            input.names,
            chan.drawings.player_changes(),
        );
        let ctx = PromptCtx {
            kind: turn.kind,
            now_us: input.now_us,
            reasons: &turn.reasons,
            view,
            watch: &chan.watchlist,
            trades: &chan.trades,
            briefs: &briefs,
            params: &chan.params,
            user_md: &user_md,
            recent: &recent,
            yesterday: &yesterday,
            settlement: &settlement,
            drawings: &drawings,
        };
        let mut text = assemble(&ctx, input.redactor);
        // The first round after the start, on a day that already has a journal: what happened so far.
        if self.recapped_day != view.day {
            self.recapped_day = view.day;
            let recap = ws.map(|w| journal::recap(w, view.day)).unwrap_or_default();
            if !recap.is_empty() {
                let made = input.redactor.scrub(&format!("【今日已发生】\n{recap}\n"));
                text = format!("{}\n{text}", made.text);
            }
        }
        text
    }

    /// Reads her answer to the round that waits, carries the decision out and goes on or ends.
    fn finish_round(
        &mut self,
        chan: &mut ChanState,
        view: &AccountView,
        sink: &mut dyn OrderSink,
        mind: &mut dyn Mind,
        result: DecisionResult,
        input: &StepIn<'_>,
    ) {
        let Some(mut active) = self.active.take() else {
            return;
        };
        let now_us = input.now_us;
        let mut next: Option<String> = None;
        match result {
            Err((class, message)) => {
                tracing::warn!(
                    "chan.turns: round.failed kind={} class={}",
                    active.kind.name(),
                    class.name()
                );
                let text = if class == crate::brain::errors::ErrorClass::Timeout {
                    ZH.exec_timeout
                } else {
                    ZH.exec_ai_failed
                };
                chan.messages
                    .push(Message::new(now_us, Speaker::System, format!("{text}（{message}）")));
            }
            Ok(reply) => next = self.read_reply(chan, view, sink, &reply, &mut active, input),
        }
        if let (Some(prompt), true) = (&next, active.chain_left > 0) {
            let id = self.next_round();
            if mind.ask(id, active.day, prompt.clone()) {
                active.id = id;
                active.chain_left -= 1;
                active.started_us = now_us;
                self.rounds_asked += 1;
                self.active = Some(active);
                return;
            }
        }
        self.end_round(chan, view, active, input);
    }

    /// Reads a reply and carries it out. The text to ask next when the round may go on.
    fn read_reply(
        &mut self,
        chan: &mut ChanState,
        view: &AccountView,
        sink: &mut dyn OrderSink,
        reply: &str,
        active: &mut Active,
        input: &StepIn<'_>,
    ) -> Option<String> {
        let now_us = input.now_us;
        let parsed = decision::parse(reply);
        let say = if parsed.silent { String::new() } else { parsed.shown() };
        chan.player.read_words(&say, now_us);
        let d = match parsed.decision {
            Ok(d) => d,
            Err(e) => {
                tracing::info!("chan.turns: decision.error kind={} err={e:?}", active.kind.name());
                chan.messages
                    .push(Message::new(now_us, Speaker::System, ZH.exec_format_error));
                if !say.is_empty() {
                    chan.messages.push(Message::new(now_us, Speaker::Chan, say));
                }
                active.notes.push(parsed.body);
                return None;
            }
        };
        if d.action == Action::Cancel {
            if let Some(id) = d.order_id {
                self.own_cancels.insert(id);
            }
        }
        let outcome = {
            let mut ctx = ExecCtx {
                sink,
                view,
                watch: &mut chan.watchlist,
                origins: &mut chan.origins,
                trades: &mut chan.trades,
                messages: &mut chan.messages,
                now_us,
                paused: chan.pause.paused,
                turn: active.kind.name(),
            };
            Executor::apply(&d, &say, &mut ctx)
        };
        // What the executor's own line does not carry of what she said.
        let told_in_line = matches!(
            (&outcome, d.action),
            (ExecOutcome::Sent { .. }, Action::Buy | Action::Sell | Action::Cancel)
        );
        if !say.is_empty() && !told_in_line {
            chan.messages.push(Message::new(now_us, Speaker::Chan, say.clone()));
        }
        if let ExecOutcome::Sent { touched: Some(t), .. } = &outcome {
            self.to_say.push(match t {
                Touched::PlayerOrder(id) => format!("你刚撤掉了玩家的挂单 #{id}。"),
                Touched::OtherOrder(id) => format!("你刚撤掉了其他终端的挂单 #{id}。"),
                Touched::PlayerPosition(s) => format!("你刚卖出了玩家持有的 {s}。"),
            });
        }
        if !(d.action == Action::Hold && say.is_empty()) {
            if let Some(ws) = &chan.workspace {
                let line = journal::line(&hhmm(now_us), &summary(&d, &outcome, &say));
                if let Err(e) = journal::append(ws, view.day, &line) {
                    tracing::warn!("chan.turns: journal.failed err=\"{e}\"");
                }
            }
        }
        if !parsed.body.is_empty() {
            active.notes.push(parsed.body);
        }
        let ends =
            d.action == Action::Hold || matches!(outcome, ExecOutcome::Skipped(crate::chan::scope::SkipReason::Paused));
        (!ends).then(|| format!("已执行：{}。还有要做的吗？没有就回复 hold。", result_line(&d, &outcome)))
    }

    /// The round is over: the review is written, the parameters tire, the schedule goes on.
    fn end_round(&mut self, chan: &mut ChanState, view: &AccountView, active: Active, input: &StepIn<'_>) {
        let now_us = input.now_us;
        if active.kind == TurnKind::Review {
            let notes: Vec<&str> = active
                .notes
                .iter()
                .map(String::as_str)
                .filter(|n| !n.is_empty())
                .collect();
            if let (Some(ws), false) = (&chan.workspace, notes.is_empty()) {
                let text = format!("## 复盘\n{}\n", notes.join("\n"));
                if let Err(e) = journal::append(ws, view.day, &text) {
                    tracing::warn!("chan.turns: journal.failed err=\"{e}\"");
                }
            }
        }
        chan.params.tick_fatigue(FATIGUE_PER_TURN);
        self.scheduler.finished(now_us);
        tracing::info!(
            "chan.turns: round.end kind={} turns_today={}",
            active.kind.name(),
            self.scheduler.turns_today()
        );
    }

    /// Lets her say something unprompted about what happened, when she may.
    fn speak(&mut self, mind: &mut dyn Mind, day: u32, now_us: u64) {
        if self.to_say.is_empty() {
            return;
        }
        if !self.gate.allow(now_us, day) || !mind.ready_to_say() {
            // What she may not say when it happens is not said later; it is in the feed for the next prompt.
            if !self.gate.allow(now_us, day) {
                self.to_say.clear();
            }
            return;
        }
        let text = format!(
            "【场景】主动发言\n{}\n你可以对玩家说一句话（≤30字），没有想说的就只回复 [SILENT]。",
            self.to_say.join("\n")
        );
        if mind.say(&text) {
            self.gate.note(now_us, day);
        }
        self.to_say.clear();
    }

    /// Settles the day once, from [`SETTLE_AT`] on a trading day: the card keeps it, the feed and the
    /// journal tell it. A day whose journal already holds a settlement is worked out again for the
    /// card and not told again.
    fn settle_today(&mut self, chan: &mut ChanState, view: &AccountView, now_us: u64) {
        if !view.trading_day || chan.settled_day == view.day || view.day == 0 {
            return;
        }
        if slot_time_us(view.day, SETTLE_AT).is_none_or(|at| now_us < at) {
            return;
        }
        chan.settled_day = view.day;
        let fills = settlement::fills_of(view);
        let closes = settlement::closes_of(view);
        let lookup = |symbol: &str| closes.get(symbol).copied();
        let before = if chan.day_params.0 == view.day {
            chan.day_params.1
        } else {
            ParamsView::of(&chan.params)
        };
        let hits = if chan.watch_hits.0 == view.day {
            chan.watch_hits.1
        } else {
            0
        };
        let settled: DaySettlement = settlement::settle(&SettleIn {
            day: view.day,
            fills: &fills,
            open: &view.day_start,
            closes: &lookup,
            trades: &chan.trades,
            tags: chan.player.tags_today(),
            watch_hits: hits,
            params: (before, ParamsView::of(&chan.params)),
        });
        let told = chan.workspace.as_ref().is_some_and(|ws| {
            journal::date_of(view.day)
                .and_then(|d| ws.read(WorkFile::Journal(d)).ok().flatten())
                .is_some_and(|text| text.contains(JOURNAL_MARK))
        });
        if !told {
            chan.messages
                .push(Message::new(now_us, Speaker::System, settled.message()));
            if let Some(ws) = &chan.workspace {
                if let Err(e) = journal::append(ws, view.day, &settled.journal_text()) {
                    tracing::warn!("chan.turns: journal.failed err=\"{e}\"");
                }
            }
        }
        tracing::info!(
            "chan.turns: settlement day={} told={} unpriced={}",
            view.day,
            !told,
            settled.unpriced.len()
        );
        chan.settlement = Some(settled);
    }

    /// One frame. `view` is the account of the frame and `events` what happened to its orders.
    #[allow(clippy::too_many_arguments)]
    fn run(
        &mut self,
        chan: &mut ChanState,
        view: &AccountView,
        events: Vec<OrderEvent>,
        sink: &mut dyn OrderSink,
        mind: &mut dyn Mind,
        input: &StepIn<'_>,
    ) -> StepOut {
        let mut out = StepOut::default();
        let now_us = input.now_us;
        if view.day != 0 {
            self.scheduler.on_day(view.day);
        }
        self.take_events(chan, view, &events, input, &mut out);

        // What the bars say, and what asks for a round.
        let attention = chan.attention();
        let symbols: Vec<String> = attention.iter().map(|a| a.symbol.clone()).collect();
        for s in &symbols {
            let held = view.holding(s).is_some();
            self.refresh(chan, s, held, view.day, input);
        }
        self.cache.retain(|s, _| symbols.contains(s));
        let states: Vec<SymbolState> = symbols
            .iter()
            .filter_map(|s| self.cache.get(s).map(|c| c.state.clone()))
            .collect();
        let (found, memory) = triggers::detect(
            &TriggerInput {
                now_us,
                view,
                symbols: &states,
                events: &events,
            },
            &self.triggers,
        );
        self.triggers = memory;
        for t in found {
            self.scheduler.push(t);
        }

        self.pause_orders(chan, view, sink, now_us);

        // The answer of the round that waits.
        if let Some((id, result)) = mind.answer() {
            if self.active.as_ref().is_some_and(|a| a.id == id) {
                self.finish_round(chan, view, sink, mind, result, input);
            }
        }
        if let Some(a) = &self.active {
            if now_us.saturating_sub(a.started_us) > ACTIVE_MAX_US {
                tracing::warn!("chan.turns: round.abandoned kind={}", a.kind.name());
                if let Some(a) = self.active.take() {
                    chan.messages
                        .push(Message::new(now_us, Speaker::System, ZH.exec_ai_failed));
                    self.end_round(chan, view, a, input);
                }
            }
        }

        self.settle_today(chan, view, now_us);

        // The next round.
        let cap = chan.config.turn_cap.unwrap_or(DAY_CAP);
        let gates = Gates::of(
            cap,
            view.trading_day && chan.orders_ready,
            chan.pause.paused,
            mind.ready_to_decide() || self.active.is_some(),
        );
        if let Some(turn) = self.scheduler.due(now_us, &gates) {
            let id = self.next_round();
            let prompt = self.prompt_of(chan, view, &turn, input);
            if mind.ask(id, view.day, prompt) {
                // What the player did to the drawings was told in the prompt.
                chan.drawings.forget_player_changes();
                self.scheduler.started(turn.kind, now_us);
                self.rounds_asked += 1;
                tracing::info!(
                    "chan.turns: round.start kind={} reasons={} turns_today={}",
                    turn.kind.name(),
                    turn.reasons.len(),
                    self.scheduler.turns_today()
                );
                self.active = Some(Active {
                    id,
                    kind: turn.kind,
                    day: view.day,
                    chain_left: turn.chain_max.saturating_sub(1),
                    started_us: now_us,
                    notes: Vec::new(),
                });
            } else {
                for t in turn.reasons {
                    self.scheduler.push(t);
                }
            }
        }

        self.speak(mind, view.day, now_us);
        out
    }
}

/// Runs one frame of the round driver on `chan`. The account of the frame is `chan.view`; nothing
/// happens before the orders of the day were taken, and nothing without an account.
pub fn drive(chan: &mut ChanState, sink: &mut dyn OrderSink, mind: &mut dyn Mind, input: &StepIn<'_>) -> StepOut {
    if !chan.orders_ready {
        return StepOut::default();
    }
    let Some(view) = chan.view.take() else {
        return StepOut::default();
    };
    let events = std::mem::take(&mut chan.events);
    let mut turns = std::mem::take(&mut chan.turns);
    let out = turns.run(chan, &view, events, sink, mind, input);
    chan.turns = turns;
    chan.view = Some(view);
    out
}

/// The next time the driver wants a frame without an event: the schedule's next round, from
/// `now_us`.
pub fn next_wake(chan: &ChanState, now_us: u64) -> Option<std::time::Duration> {
    chan.turns.scheduler.next_wake(now_us)
}

/// The text of a price for the notes of a decision.
#[allow(dead_code)]
fn money(p: Price) -> String {
    price_text(p)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use kunlun_client::{OrdStatus, OrdType};

    use super::*;
    use crate::chan::clock::slot_time_us;
    use crate::chan::executor::Recorder;
    use crate::chan::view::{Holding, OrderView, Quote};
    use crate::chan::watchlist::AddedBy;

    const DAY: u32 = 20_261_209;

    fn at(h: u8, m: u8, s: u64) -> u64 {
        slot_time_us(DAY, (h, m)).unwrap() + s * 1_000_000
    }

    fn px(text: &str) -> Price {
        text.parse().unwrap()
    }

    fn holding(symbol: &str, qty: i64, last: &str) -> Holding {
        Holding {
            symbol: symbol.to_string(),
            name: None,
            qty,
            q_open: qty,
            sellable_today: qty,
            avg_cost: Some(px("10")),
            last: Some(px(last)),
            prev_close: None,
            unrealized: None,
            has_target: false,
        }
    }

    fn quote(last: &str, now_us: u64) -> Quote {
        Quote {
            last: px(last),
            received_us: now_us,
            usable: true,
        }
    }

    fn order(id: u64, symbol: &str, side: Side, origin: Origin, status: OrdStatus) -> OrderView {
        OrderView {
            order_id: Some(id),
            client_ref: Some(id as u32),
            symbol: symbol.to_string(),
            side,
            ord_type: Some(OrdType::Limit),
            price: Some(px("12")),
            qty: 100,
            cum_qty: 0,
            leaves_qty: 100,
            avg_px: None,
            status,
            queued: false,
            release_at_us: None,
            origin,
            updated_us: 1,
            reject: None,
            cancel_sent: false,
        }
    }

    fn state(view: AccountView) -> ChanState {
        let mut chan = ChanState::new(None, Arc::new(|| {}), 0);
        chan.orders_ready = true;
        chan.view = Some(view);
        chan
    }

    fn base_view(now_us: u64) -> AccountView {
        AccountView {
            now_us,
            day: DAY,
            trading_day: true,
            holdings: vec![holding("000001", 500, "11.31")],
            quotes: BTreeMap::from([("000001".to_string(), quote("11.31", now_us))]),
            ..AccountView::default()
        }
    }

    struct Rig {
        chan: ChanState,
        sink: Recorder,
        mind: ScriptedMind,
        chart: ChartView,
        redactor: Redactor,
    }

    impl Rig {
        fn new(view: AccountView) -> Self {
            Rig {
                chan: state(view),
                sink: Recorder::new(),
                mind: ScriptedMind::new(),
                chart: ChartView {
                    days: 1,
                    stick_right: false,
                    pad_bars: 0,
                    vp_enabled: true,
                    vp: Default::default(),
                    vp_width: 0.5,
                    tone_enabled: true,
                    tone: Default::default(),
                },
                redactor: Redactor::default(),
            }
        }

        fn step(&mut self, now_us: u64) -> StepOut {
            if let Some(v) = &mut self.chan.view {
                v.now_us = now_us;
            }
            let names = |_: &str| None;
            drive(
                &mut self.chan,
                &mut self.sink,
                &mut self.mind,
                &StepIn {
                    now_us,
                    tz: "Asia/Shanghai",
                    chart: &self.chart,
                    redactor: &self.redactor,
                    names: &names,
                    chart_symbol: None,
                },
            )
        }

        fn said(&self, needle: &str) -> bool {
            self.chan.messages.visible().any(|m| m.text.contains(needle))
        }
    }

    #[test]
    fn the_proactive_gate_allows_one_per_five_minutes_and_twenty_per_day() {
        let mut g = ProactiveGate::default();
        let t = at(10, 0, 0);
        assert!(g.allow(t, DAY));
        g.note(t, DAY);
        assert!(!g.allow(t + PROACTIVE_GAP_US - 1, DAY));
        assert!(g.allow(t + PROACTIVE_GAP_US, DAY));
        for n in 1..PROACTIVE_PER_DAY {
            g.note(t + u64::from(n) * PROACTIVE_GAP_US, DAY);
        }
        assert!(!g.allow(t + 100 * PROACTIVE_GAP_US, DAY), "the day's twenty are used");
        assert!(
            g.allow(t + 100 * PROACTIVE_GAP_US, DAY + 1),
            "the next day starts again"
        );
    }

    #[test]
    fn a_round_starts_at_the_open_and_a_decision_is_carried_out_through_the_sink() {
        let mut rig = Rig::new(base_view(at(9, 35, 5)));
        rig.chan.watchlist.add("600519", AddedBy::Chan, 1, None).unwrap();
        // The round starts: the prompt names the scene and the holding.
        rig.step(at(9, 35, 5));
        assert_eq!(rig.mind.asked.len(), 1);
        let (_, day, prompt) = &rig.mind.asked[0];
        assert_eq!(*day, DAY);
        assert!(prompt.contains("【场景】决策") && prompt.contains("000001"), "{prompt}");
        assert!(rig.chan.turns.is_active());
        // No answer yet: nothing is sent, and no second round starts.
        rig.step(at(9, 35, 6));
        assert!(rig.sink.orders.is_empty() && rig.mind.asked.len() == 1);
        // The answer: a buy of a watched symbol, with a stop she wrote out of habit.
        rig.mind.reply(
            "action: buy\nsymbol: 600519\nqty: 250\nprice: 1500.004\nstop: 1480\nrule: R2\nconfidence: 70",
            "放量站上价值区，先买一点",
        );
        rig.step(at(9, 35, 7));
        assert_eq!(rig.sink.orders.len(), 1);
        let o = &rig.sink.orders[0];
        assert_eq!((o.symbol.as_str(), o.qty, o.side), ("600519", 200, Side::Buy));
        assert_eq!(o.ord_type, OrdType::Limit);
        assert!(!rig.chan.turns.is_active());
        assert!(rig.said("【R2 价值区突破】"), "the decision is told");
        assert!(!rig.said("止损") && !rig.said("1,480"), "the stop is passed over");
        assert_eq!(rig.chan.turns.turns_today(), 1);
        assert!(rig.chan.params.fatigue > 0.0, "a round tires her");
    }

    #[test]
    fn a_reply_without_a_block_is_a_hold_and_a_failed_round_is_told() {
        let mut rig = Rig::new(base_view(at(9, 35, 5)));
        rig.step(at(9, 35, 5));
        rig.mind.replies.push_back(Ok("我觉得先看看".to_string()));
        rig.step(at(9, 35, 6));
        assert!(rig.sink.orders.is_empty());
        assert!(rig.said(ZH.exec_format_error));
        // The next round (half an hour on) fails for good.
        rig.step(at(10, 5, 7));
        assert_eq!(rig.mind.asked.len(), 2);
        rig.mind
            .replies
            .push_back(Err((crate::brain::errors::ErrorClass::Timeout, "回应超时".to_string())));
        rig.step(at(10, 5, 8));
        assert!(rig.said(ZH.exec_timeout));
        assert!(!rig.chan.turns.is_active());
        assert_eq!(rig.chan.turns.turns_today(), 2, "a failed round counts");
    }

    #[test]
    fn the_pre_open_round_chains_up_to_five_sub_rounds_and_counts_as_one() {
        let mut rig = Rig::new(base_view(at(9, 20, 1)));
        rig.chan.watchlist.add("600519", AddedBy::Chan, 1, None).unwrap();
        rig.step(at(9, 20, 1));
        assert_eq!(rig.mind.asked.len(), 1);
        for n in 0..4u64 {
            rig.mind.reply(
                "action: buy\nsymbol: 600519\nqty: 100\nprice: 1500\nrule: R1",
                "挂一张承接单",
            );
            rig.step(at(9, 20, 2 + n));
            assert_eq!(rig.mind.asked.len(), 2 + n as usize, "sub-round {n}");
            assert!(rig.mind.asked[1 + n as usize].2.contains("已执行：buy 600519 已送出"));
        }
        // The fifth answer ends the chain whatever it says.
        rig.mind.reply("action: buy\nsymbol: 600519\nqty: 100\nprice: 1500", "");
        rig.step(at(9, 20, 9));
        assert_eq!(rig.sink.orders.len(), 5);
        assert!(!rig.chan.turns.is_active());
        assert_eq!(rig.mind.asked.len(), 5);
        assert_eq!(rig.chan.turns.turns_today(), 1);
        // A hold ends the chain early.
        let mut rig = Rig::new(base_view(at(9, 20, 1)));
        rig.step(at(9, 20, 1));
        rig.mind.reply("action: hold", "");
        rig.step(at(9, 20, 2));
        assert!(!rig.chan.turns.is_active());
    }

    #[test]
    fn a_paused_character_starts_no_round_and_sends_nothing() {
        let mut rig = Rig::new(base_view(at(10, 0, 0)));
        rig.chan.toggle_pause(at(10, 0, 0));
        assert!(rig.said(ZH.msg_paused));
        rig.step(at(10, 0, 1));
        assert!(rig.mind.asked.is_empty(), "no round while paused");
        assert!(rig.sink.orders.is_empty() && rig.sink.cancels.is_empty());
        // Resumed, the rounds start again.
        rig.chan.toggle_pause(at(10, 0, 2));
        assert!(rig.said(ZH.msg_resumed));
        rig.step(at(10, 0, 12));
        assert_eq!(rig.mind.asked.len(), 1);
        assert!(rig.sink.orders.is_empty());
    }

    #[test]
    fn pausing_cancels_her_orders_when_the_setting_says_so() {
        let mut view = base_view(at(10, 0, 0));
        view.orders = vec![
            order(9001, "600036", Side::Buy, Origin::Chan, OrdStatus::New),
            order(9002, "600036", Side::Buy, Origin::Player, OrdStatus::New),
        ];
        let mut rig = Rig::new(view);
        rig.chan.config.pause.cancel_orders = true;
        rig.chan.toggle_pause(at(10, 0, 0));
        rig.step(at(10, 0, 1));
        assert_eq!(rig.sink.cancels, vec![9001], "only hers");
        assert!(rig.said(ZH.msg_pause_cancelled));
        // Cancelled by her own pause, it is not a surprise.
        let done = OrderEvent::Done {
            order: order(9001, "600036", Side::Buy, Origin::Chan, OrdStatus::Canceled),
        };
        rig.chan.events.push(done);
        let out = rig.step(at(10, 0, 2));
        assert!(!out.events.contains(&ParamEvent::OrderCancelledByOther));
    }

    #[test]
    fn nothing_sells_her_holding_however_far_it_falls_without_a_decision_of_hers() {
        let mut view = base_view(at(9, 30, 0));
        view.holdings = vec![holding("600519", 200, "1400.00")];
        view.quotes = BTreeMap::from([("600519".to_string(), quote("1400.00", at(9, 30, 0)))]);
        let mut rig = Rig::new(view);
        rig.mind.offline = true;
        // A lot of hers bought at 1523.10, far above the price.
        rig.chan
            .trades
            .on_buy_fill("600519", 200, px("1523.10"), Some(px("1505.00")), 1, DAY);
        for minute in 0..90 {
            let now = at(9, 30, 0) + minute * 60_000_000;
            if let Some(v) = &mut rig.chan.view {
                v.quotes = BTreeMap::from([("600519".to_string(), quote("1400.00", now))]);
            }
            rig.step(now);
        }
        assert!(rig.sink.orders.is_empty() && rig.sink.cancels.is_empty());
        assert_eq!(rig.chan.trades.lots_remaining("600519"), 200);
    }

    #[test]
    fn her_sale_at_a_loss_closes_the_lot_with_a_loss_event_and_she_may_tell_the_player() {
        let mut view = base_view(at(9, 35, 5));
        view.holdings = vec![holding("600519", 200, "1490.00")];
        view.quotes = BTreeMap::from([("600519".to_string(), quote("1490.00", at(9, 35, 5)))]);
        let mut rig = Rig::new(view);
        // A lot of hers bought at 1523.10, measured from 1505.
        rig.chan
            .trades
            .on_buy_fill("600519", 200, px("1523.10"), Some(px("1505.00")), 1, DAY);
        // The round of the open: she decides to sell.
        rig.step(at(9, 35, 5));
        assert_eq!(rig.mind.asked.len(), 1);
        rig.mind.reply(
            "action: sell\nsymbol: 600519\nqty: 200\nprice: market\nrule: R4",
            "跌回价值区下方，认错卖出",
        );
        rig.step(at(9, 35, 6));
        assert_eq!(rig.sink.orders.len(), 1);
        assert_eq!((rig.sink.orders[0].qty, rig.sink.orders[0].side), (200, Side::Sell));
        // The fill closes the lot at a loss.
        let mut sold = order(5, "600519", Side::Sell, Origin::Chan, OrdStatus::Filled);
        sold.client_ref = Some(101);
        rig.chan.events.push(OrderEvent::Fill {
            order: sold,
            qty: 200,
            price: Some(px("1490.00")),
        });
        let out = rig.step(at(9, 35, 7));
        assert!(out.events.contains(&ParamEvent::StopOut), "{:?}", out.events);
        assert!(rig.said(ZH.msg_lot_closed));
        assert!(rig.chan.trades.lots().is_empty());
        let closed = &rig.chan.trades.closed()[0];
        assert_eq!(closed.exit_kind, ExitKind::Manual);
        let r = closed.r.unwrap();
        assert!((r - (-33.1 / 18.1)).abs() < 1e-6, "{r}");
        // She is told to say something about the loss.
        assert!(rig.mind.told.iter().any(|t| t.contains("亏损")), "{:?}", rig.mind.told);
    }

    #[test]
    fn a_rejected_order_of_hers_is_an_event_and_is_not_sent_again() {
        let mut view = base_view(at(10, 0, 0));
        view.holdings = vec![holding("600519", 200, "1490.00")];
        view.quotes = BTreeMap::from([("600519".to_string(), quote("1490.00", at(10, 0, 0)))]);
        let mut rig = Rig::new(view);
        rig.mind.offline = true;
        let mut rejected = order(5, "600519", Side::Sell, Origin::Chan, OrdStatus::Rejected);
        rejected.reject = Some("超过可卖数量".to_string());
        rig.chan.messages.push(Message::new(
            at(10, 0, 11),
            Speaker::System,
            "委托被拒：600519 卖，超过可卖数量",
        ));
        rig.chan.events.push(OrderEvent::Rejected {
            order: rejected,
            reason: "超过可卖数量".to_string(),
        });
        let out = rig.step(at(10, 0, 12));
        assert!(out.events.contains(&ParamEvent::OrderRejected));
        assert!(rig.sink.orders.is_empty(), "nothing sends it again");
    }

    #[test]
    fn the_review_writes_the_journal_with_what_she_wrote() {
        let mut rig = Rig::new(base_view(at(15, 5, 1)));
        let dir = tempfile::tempdir().unwrap();
        let ws = crate::workspace::Workspace::open(dir.path(), "A1").unwrap();
        let file = ws.dir().join("journal").join("2026-12-09.md");
        rig.chan.workspace = Some(ws);
        rig.step(at(15, 5, 1));
        assert_eq!(rig.mind.asked.len(), 1);
        assert!(rig.mind.asked[0].2.contains("盘后复盘"));
        rig.mind.reply("action: hold", "今天先到这");
        rig.step(at(15, 5, 2));
        let text = std::fs::read_to_string(file).unwrap_or_default();
        assert!(text.contains("今天先到这"), "{text}");
        assert!(text.contains("## 复盘"), "{text}");
    }

    #[test]
    fn the_rounds_stop_at_the_day_cap_but_the_closing_ones_still_run() {
        let mut rig = Rig::new(base_view(at(9, 35, 5)));
        // A cap of three keeps one round for the closing ones.
        rig.chan.config.turn_cap = Some(3);
        rig.step(at(9, 35, 5));
        rig.mind.reply("action: hold", "");
        rig.step(at(9, 35, 6));
        assert_eq!(rig.chan.turns.turns_today(), 1);
        rig.step(at(10, 5, 7));
        rig.mind.reply("action: hold", "");
        rig.step(at(10, 5, 8));
        assert_eq!(rig.chan.turns.turns_today(), 2);
        // The next routine round is not allowed, the pre-close round is.
        rig.step(at(10, 40, 1));
        assert_eq!(rig.chan.turns.turns_today(), 2);
        rig.step(at(14, 50, 1));
        assert_eq!(rig.chan.turns.turns_today(), 3);
        assert!(rig.mind.asked.last().unwrap().2.contains("决策"));
    }

    #[test]
    fn a_round_that_is_never_answered_is_given_up() {
        let mut rig = Rig::new(base_view(at(9, 35, 5)));
        rig.step(at(9, 35, 5));
        assert!(rig.chan.turns.is_active());
        rig.step(at(9, 35, 5) + ACTIVE_MAX_US + 1_000_000);
        assert!(!rig.chan.turns.is_active());
        assert!(rig.said(ZH.exec_ai_failed));
    }

    #[test]
    fn nothing_runs_before_the_orders_of_the_day_are_in_or_without_a_trading_day() {
        let mut rig = Rig::new(base_view(at(9, 35, 5)));
        rig.chan.orders_ready = false;
        rig.step(at(9, 35, 5));
        assert!(rig.mind.asked.is_empty());
        let mut view = base_view(at(9, 35, 5));
        view.trading_day = false;
        let mut rig = Rig::new(view);
        rig.step(at(9, 35, 5));
        assert!(rig.mind.asked.is_empty());
    }

    #[test]
    fn the_prompt_tells_what_is_drawn_and_the_players_changes_since_her_last_round_once() {
        use crate::chan::drawings::{Actor, Applied, DrawingCommand, DrawingPatch};
        use kunlun_trading_app::model::chart_objects::Geometry;
        let mut rig = Rig::new(base_view(at(9, 35, 5)));
        rig.chan.watchlist.add("600519", AddedBy::Chan, 1, None).unwrap();
        rig.chan.drawings.reset(true);
        let made = rig.chan.drawings.apply(
            DrawingCommand::Create {
                symbol: "600519".into(),
                shape: Geometry::HLine { price: px("1505") },
                style: None,
                show_price: None,
                name: None,
                description: Some("前高".into()),
            },
            Actor::Player,
            1,
        );
        let Ok(Applied::Created { id, .. }) = made else {
            panic!("{made:?}")
        };
        rig.step(at(9, 35, 5));
        let first = rig.mind.asked[0].2.clone();
        assert!(first.contains("【图形】"), "{first}");
        assert!(first.contains("- 水平线 1「前高」 1505.00（玩家画的）"), "{first}");
        assert!(first.contains("自上一回合以来：玩家新增 1 个。"), "{first}");
        assert!(
            first.find("【候选讯号】").unwrap() < first.find("【图形】").unwrap()
                && first.find("【图形】").unwrap() < first.find("【账户】").unwrap_or(usize::MAX),
            "the section follows the signals: {first}"
        );
        // Her own change is not the player's: only the player's count.
        rig.mind.replies.push_back(Ok("我觉得先看看".to_string()));
        rig.step(at(9, 35, 6));
        let rename = DrawingCommand::Update {
            id,
            patch: DrawingPatch {
                description: Some("压力".into()),
                ..DrawingPatch::default()
            },
            base_updated_us: None,
        };
        rig.chan.drawings.apply(rename, Actor::Player, 2).unwrap();
        rig.step(at(10, 5, 7));
        let second = rig.mind.asked[1].2.clone();
        assert!(second.contains("水平线 1「压力」"), "{second}");
        assert!(second.contains("自上一回合以来：玩家修改 1 个。"), "{second}");
        assert!(
            !second.contains("新增"),
            "what was told before is not told again: {second}"
        );
        // Nothing done since: the drawings are listed and the sentence is gone.
        rig.mind.replies.push_back(Ok("我觉得先看看".to_string()));
        rig.step(at(10, 5, 8));
        rig.step(at(10, 40, 1));
        let third = rig.mind.asked[2].2.clone();
        assert!(
            third.contains("水平线 1「压力」") && !third.contains("自上一回合"),
            "{third}"
        );
        // No drawings and nothing done: no section at all.
        let mut rig = Rig::new(base_view(at(9, 35, 5)));
        rig.chan.drawings.reset(true);
        rig.step(at(9, 35, 5));
        assert!(!rig.mind.asked[0].2.contains("【图形】"));
    }
}
