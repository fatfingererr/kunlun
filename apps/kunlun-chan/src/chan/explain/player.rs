//! Plays the steps of an explanation: which sentence is in the bubble, how much of it is shown, when
//! the next one comes, when the chart is turned to another symbol and waited for.
//!
//! The player is a state machine. It never reads a clock or touches the window: the time (in
//! microseconds) and the little it needs to know of the window ([`View`]) are arguments, and what it
//! wants done comes back as [`Effect`]s for the window to carry out. Its clock is the sum of the
//! intervals between the calls it gets, so a pause stops it and a call that comes late does not make
//! it skip sentences: one sentence passes at most for each call.
//!
//! ```text
//!  Idle ─prepare→ Preparing ─begin→ Asking? ─answer→ Moving ⇄ Saying ─→ Ended ─5 s→ Idle
//! ```
//!
//! Every sentence stays [`STAY_S`] seconds times the speed and then the next one comes by itself,
//! wherever the pointer is; its letters appear 25 to the second. Before a sentence about another
//! symbol the player asks for the chart to be turned and waits until the chart and the chart's
//! objects are on that symbol (at least 0.6 seconds after the turn, at most 6); a chart that does not
//! come is not waited for again, the sentences are said and the drawings of that symbol are not made.
//! Pure.

use std::collections::BTreeSet;

use super::{DrawRef, Mood, Planned, Step};

/// How many letters of a sentence appear in a second.
pub const LETTERS_PER_SECOND: u64 = 25;
/// The time between two letters, in microseconds.
const LETTER_US: u64 = 1_000_000 / LETTERS_PER_SECOND;
/// How long a sentence stays in the bubble at the normal speed, in seconds: the same for every
/// sentence, since none is longer than [`SAY_MAX`](super::SAY_MAX) letters.
pub const STAY_S: f64 = 5.0;
/// The least time after a symbol is asked for before the chart counts as there, in microseconds.
pub const MOVE_MIN_US: u64 = 600_000;
/// The longest the player waits for the chart, in microseconds.
pub const MOVE_MAX_US: u64 = 6_000_000;
/// How long the last sentence stays in the bubble after the explanation is over, in microseconds.
pub const END_HOLD_US: u64 = 5_000_000;
/// How often the chart is looked at while it is waited for, in microseconds.
const MOVE_POLL_US: u64 = 50_000;

/// How fast she talks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Speed {
    /// Slower: the stays are 1.3 times as long
    Slow,
    /// As the stays are
    #[default]
    Normal,
    /// Faster: three quarters of the stay
    Fast,
}

impl Speed {
    /// The word a setting names it by.
    pub fn as_str(self) -> &'static str {
        match self {
            Speed::Slow => "slow",
            Speed::Normal => "normal",
            Speed::Fast => "fast",
        }
    }

    /// The speed a setting names; `None` for a word that is none of them.
    pub fn from_setting(word: &str) -> Option<Speed> {
        match word.trim().to_ascii_lowercase().as_str() {
            "slow" => Some(Speed::Slow),
            "normal" => Some(Speed::Normal),
            "fast" => Some(Speed::Fast),
            _ => None,
        }
    }

    /// What the stays are multiplied by.
    pub fn factor(self) -> f64 {
        match self {
            Speed::Slow => 1.3,
            Speed::Normal => 1.0,
            Speed::Fast => 0.75,
        }
    }
}

/// How long a sentence stays in the bubble, in microseconds.
pub fn stay_us(speed: Speed) -> u64 {
    (STAY_S * speed.factor() * 1_000_000.0).round() as u64
}

/// What the player needs to know of the window each time it is called.
#[derive(Debug, Clone, Copy, Default)]
pub struct View<'a> {
    /// The symbol of the chart
    pub chart_symbol: Option<&'a str>,
    /// The symbol the chart's objects were last given for
    pub projection_symbol: Option<&'a str>,
}

impl View<'_> {
    fn shows(&self, symbol: &str) -> bool {
        self.chart_symbol == Some(symbol) && self.projection_symbol == Some(symbol)
    }
}

/// Why the player stands still.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseBy {
    /// The player pressed the button
    Player,
    /// The player touched the order form
    Form,
    /// The player turned the chart to another symbol
    Symbol,
    /// The player sent a line of chat
    Chat,
    /// A dialog is open
    Dialog,
}

/// How an explanation ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The last sentence was said
    Done,
    /// The player stopped it, or there was nothing to play
    Stopped,
    /// The player did not want it to begin
    Declined,
}

/// What the window is to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Turn the chart to this symbol (the order form's code)
    PickSymbol(String),
    /// Look like this
    Face(Mood),
    /// Make these drawings of `symbol` (the drawings of the step with this index)
    Draw {
        /// The symbol
        symbol: String,
        /// The step the drawings belong to
        step: usize,
        /// What to draw
        draws: Vec<Planned>,
    },
    /// Draw these stronger while the sentence is on: they are on the chart already
    Again(Vec<DrawRef>),
    /// Point her hand at this price of the chart of `symbol`
    Point {
        /// The symbol
        symbol: String,
        /// The price
        price: f64,
    },
    /// The explanation is over
    Finished(End),
}

#[derive(Debug, Clone, PartialEq)]
enum Phase {
    Idle,
    /// Waiting for a script
    Preparing {
        waited_us: u64,
    },
    /// The steps are ready and the player is asked whether to begin
    Asking,
    /// The chart is being turned for a step
    Moving {
        step: usize,
        waited_us: u64,
    },
    Saying {
        step: usize,
        /// The time the stay has run, which a pause holds
        elapsed_us: u64,
        /// The time the letters have had to appear
        reveal_us: u64,
    },
    /// The last sentence is held in the bubble
    Ended {
        held_us: u64,
    },
}

/// What the bubble shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bubble<'a> {
    /// The whole sentence
    pub text: &'a str,
    /// How many of its characters are shown
    pub shown: usize,
    /// The number of the sentence, from 0
    pub index: usize,
    /// How many sentences there are
    pub total: usize,
    /// Why it stands still, if it does
    pub paused: Option<PauseBy>,
    /// Whether the chart is being waited for
    pub waiting: bool,
    /// Whether the explanation is over and the last sentence is only held
    pub ended: bool,
    /// Whether there is a sentence before this one
    pub can_prev: bool,
}

/// The player.
#[derive(Debug, Clone)]
pub struct Player {
    steps: Vec<Step>,
    phase: Phase,
    paused: Option<PauseBy>,
    speed: Speed,
    mark_us: u64,
    /// The steps whose drawings have been made
    entered: BTreeSet<usize>,
    /// The symbol the chart did not come to; its drawings are not made
    failed: Option<String>,
    /// What was going on when the player was asked again whether to go on
    stashed: Option<Phase>,
}

impl Default for Player {
    fn default() -> Self {
        Player::new()
    }
}

impl Player {
    /// A player with nothing to play.
    pub fn new() -> Self {
        Player {
            steps: Vec::new(),
            phase: Phase::Idle,
            paused: None,
            speed: Speed::Normal,
            mark_us: 0,
            entered: BTreeSet::new(),
            failed: None,
            stashed: None,
        }
    }

    /// Sets how fast she talks; it counts from the sentence that is on.
    pub fn set_speed(&mut self, speed: Speed) {
        self.speed = speed;
    }

    /// How fast she talks.
    pub fn speed(&self) -> Speed {
        self.speed
    }

    /// Whether an explanation is being prepared, asked about, played or held at its end.
    pub fn is_active(&self) -> bool {
        self.phase != Phase::Idle
    }

    /// Whether a script is being waited for.
    pub fn is_preparing(&self) -> bool {
        matches!(self.phase, Phase::Preparing { .. })
    }

    /// Whether the player waits for an answer to begin.
    pub fn is_asking(&self) -> bool {
        self.phase == Phase::Asking
    }

    /// Whether sentences are being said (or the chart is being turned for one), paused or not.
    pub fn is_playing(&self) -> bool {
        matches!(self.phase, Phase::Moving { .. } | Phase::Saying { .. })
    }

    /// Whether the last sentence is only being held.
    pub fn is_ended(&self) -> bool {
        matches!(self.phase, Phase::Ended { .. })
    }

    /// Why the player stands still.
    pub fn paused(&self) -> Option<PauseBy> {
        self.paused
    }

    /// The index of the sentence that is on.
    pub fn step_index(&self) -> Option<usize> {
        match self.phase {
            Phase::Moving { step, .. } | Phase::Saying { step, .. } => Some(step),
            Phase::Ended { .. } => self.steps.len().checked_sub(1),
            _ => None,
        }
    }

    /// The steps being played.
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// How long a script has been waited for, in microseconds; 0 when none is.
    pub fn waited_us(&self) -> u64 {
        match self.phase {
            Phase::Preparing { waited_us } => waited_us,
            _ => 0,
        }
    }

    fn dt(&mut self, now: u64) -> u64 {
        let dt = now.saturating_sub(self.mark_us);
        self.mark_us = now;
        dt
    }

    fn clear(&mut self) {
        self.steps.clear();
        self.phase = Phase::Idle;
        self.paused = None;
        self.entered.clear();
        self.failed = None;
        self.stashed = None;
    }

    /// Forgets everything without a word: for a logout or another account.
    pub fn reset(&mut self) {
        self.clear();
    }

    /// Starts waiting for a script at `now`; whatever was going on ends first, with its effect.
    pub fn prepare(&mut self, now: u64) -> Vec<Effect> {
        let fx = self.stop(now);
        self.phase = Phase::Preparing { waited_us: 0 };
        self.mark_us = now;
        fx
    }

    /// Begins to play `steps` at `now`: after an answer when `ask` is true (the player's order form
    /// holds something the explanation would replace), else at once. No steps: the explanation is
    /// over with nothing said.
    pub fn begin(&mut self, now: u64, steps: Vec<Step>, ask: bool, view: &View<'_>) -> Vec<Effect> {
        self.clear();
        self.mark_us = now;
        if steps.is_empty() {
            return vec![Effect::Finished(End::Stopped)];
        }
        self.steps = steps;
        if ask {
            self.phase = Phase::Asking;
            return Vec::new();
        }
        self.enter(0, view)
    }

    /// The answer to the question whether to begin, or whether to go on.
    pub fn answer(&mut self, now: u64, yes: bool, view: &View<'_>) -> Vec<Effect> {
        if self.phase != Phase::Asking {
            return Vec::new();
        }
        self.mark_us = now;
        if !yes {
            self.clear();
            return vec![Effect::Finished(End::Declined)];
        }
        match self.stashed.take() {
            Some(phase) => {
                self.phase = phase;
                self.recheck(view)
            }
            None => self.enter(0, view),
        }
    }

    /// Asks again whether to go on, from a pause: what was going on waits for the answer.
    pub fn ask(&mut self, now: u64) {
        if self.paused.is_some() && self.is_playing() {
            self.stashed = Some(std::mem::replace(&mut self.phase, Phase::Asking));
            self.paused = None;
            self.mark_us = now;
        }
    }

    /// Stops what is going on; the effect says it was stopped, unless nothing was playing or the
    /// explanation was already over.
    pub fn stop(&mut self, now: u64) -> Vec<Effect> {
        self.mark_us = now;
        let ended = matches!(self.phase, Phase::Idle | Phase::Ended { .. });
        self.clear();
        if ended {
            Vec::new()
        } else {
            vec![Effect::Finished(End::Stopped)]
        }
    }

    /// Stands still for `by`; only sentences being said, or a chart being waited for, can be held.
    pub fn pause(&mut self, now: u64, by: PauseBy) {
        self.account(now);
        if self.is_playing() && self.paused.is_none() {
            self.paused = Some(by);
        }
    }

    /// Goes on after a pause. When the chart is no longer on the symbol of the sentence that is on
    /// (the player turned it meanwhile) it is turned again, and the sentence starts over once it is
    /// there; what that sentence drew stays and is not drawn twice.
    pub fn resume(&mut self, now: u64, view: &View<'_>) -> Vec<Effect> {
        self.mark_us = now;
        self.paused = None;
        self.recheck(view)
    }

    /// Pauses, or goes on when paused.
    pub fn toggle_pause(&mut self, now: u64, view: &View<'_>) -> Vec<Effect> {
        if self.paused.is_some() {
            self.resume(now, view)
        } else {
            self.pause(now, PauseBy::Player);
            Vec::new()
        }
    }

    /// Turns the chart again when it is not on the symbol of the sentence that is on, unless that
    /// symbol is one the chart did not come to.
    fn recheck(&mut self, view: &View<'_>) -> Vec<Effect> {
        let Some(step) = self.step_index().filter(|_| self.is_playing()) else {
            return Vec::new();
        };
        match &self.steps[step].symbol {
            Some(symbol) if view.chart_symbol != Some(symbol.as_str()) && self.failed.as_ref() != Some(symbol) => {
                self.enter(step, view)
            }
            _ => Vec::new(),
        }
    }

    /// Adds the time since the last call to what is running: the wait for a script, the wait for the
    /// chart, the letters of a sentence and its stay (which a pause holds), the hold of the end.
    fn account(&mut self, now: u64) {
        let dt = self.dt(now);
        let running = self.paused.is_none();
        match &mut self.phase {
            Phase::Preparing { waited_us } => *waited_us += dt,
            Phase::Moving { waited_us, .. } if running => *waited_us += dt,
            Phase::Saying {
                elapsed_us, reveal_us, ..
            } => {
                *reveal_us += dt;
                if running {
                    *elapsed_us += dt;
                }
            }
            Phase::Ended { held_us } => *held_us += dt,
            _ => {}
        }
    }

    /// Goes to sentence `step`: turns the chart if it has to, else begins to say it.
    fn enter(&mut self, step: usize, view: &View<'_>) -> Vec<Effect> {
        let symbol = self.steps[step].symbol.clone();
        if self.failed != symbol {
            self.failed = None;
        }
        let mut fx = Vec::new();
        if let Some(symbol) = &symbol {
            let missed = self.failed.as_ref() == Some(symbol);
            if !missed && !view.shows(symbol) {
                if view.chart_symbol != Some(symbol.as_str()) {
                    fx.push(Effect::PickSymbol(symbol.clone()));
                }
                self.phase = Phase::Moving { step, waited_us: 0 };
                return fx;
            }
        }
        fx.extend(self.say(step));
        fx
    }

    /// Begins to say sentence `step`. Its drawings are made the first time only; her hand points and
    /// its drawings are drawn stronger every time it is said.
    fn say(&mut self, step: usize) -> Vec<Effect> {
        self.phase = Phase::Saying {
            step,
            elapsed_us: 0,
            reveal_us: 0,
        };
        let first = self.entered.insert(step);
        let planned = &self.steps[step];
        let mut fx = Vec::new();
        if let Some(mood) = planned.mood {
            fx.push(Effect::Face(mood));
        }
        let missed = planned.symbol.is_some() && planned.symbol == self.failed;
        if let (false, Some(symbol)) = (missed, &planned.symbol) {
            if first && !planned.draws.is_empty() {
                fx.push(Effect::Draw {
                    symbol: symbol.clone(),
                    step,
                    draws: planned.draws.clone(),
                });
            }
            let stressed = self.stressed(step, first);
            if !stressed.is_empty() {
                fx.push(Effect::Again(stressed));
            }
            if let Some(price) = self.price_of(step) {
                fx.push(Effect::Point {
                    symbol: symbol.clone(),
                    price,
                });
            }
        }
        fx
    }

    /// The price her hand points at in sentence `step`: the first that a drawing of its own has, else
    /// the first that an earlier drawing it names has, when that one is on the same symbol.
    fn price_of(&self, step: usize) -> Option<f64> {
        let planned = &self.steps[step];
        planned.draws.iter().find_map(Planned::focus_price).or_else(|| {
            planned.again.iter().find_map(|named| {
                let made = self.steps.get(named.step)?;
                let draw = made.draws.get(named.draw)?;
                draw.focus_price().filter(|_| made.symbol == planned.symbol)
            })
        })
    }

    /// The drawings sentence `step` is about, besides the ones it makes now: the earlier ones it
    /// names, and its own when it is said again (`first` false) or names any.
    fn stressed(&self, step: usize, first: bool) -> Vec<DrawRef> {
        let planned = &self.steps[step];
        if first && planned.again.is_empty() {
            return Vec::new();
        }
        let mut refs: Vec<DrawRef> = (0..planned.draws.len()).map(|draw| DrawRef { step, draw }).collect();
        for named in &planned.again {
            if !refs.contains(named) {
                refs.push(*named);
            }
        }
        refs
    }

    fn finish(&mut self) -> Vec<Effect> {
        self.phase = Phase::Ended { held_us: 0 };
        self.paused = None;
        vec![Effect::Finished(End::Done)]
    }

    /// Goes on to the sentence after the one that is on, or ends after the last.
    fn advance(&mut self, view: &View<'_>) -> Vec<Effect> {
        let Some(step) = self.step_index().filter(|_| self.is_playing()) else {
            return Vec::new();
        };
        if step + 1 >= self.steps.len() {
            return self.finish();
        }
        self.enter(step + 1, view)
    }

    /// Goes to the next sentence, or ends after the last.
    pub fn next(&mut self, now: u64, view: &View<'_>) -> Vec<Effect> {
        self.account(now);
        self.advance(view)
    }

    /// Goes back to the sentence before, or to the start of the first. The drawings already made stay.
    pub fn prev(&mut self, now: u64, view: &View<'_>) -> Vec<Effect> {
        self.account(now);
        let Some(step) = self.step_index().filter(|_| self.is_playing()) else {
            return Vec::new();
        };
        self.enter(step.saturating_sub(1), view)
    }

    /// Moves the player on to `now`, and returns what is to be done.
    pub fn tick(&mut self, now: u64, view: &View<'_>) -> Vec<Effect> {
        self.account(now);
        let running = self.paused.is_none();
        match self.phase.clone() {
            Phase::Moving { step, waited_us } if running => {
                let symbol = self.steps[step].symbol.clone().unwrap_or_default();
                if view.shows(&symbol) && waited_us >= MOVE_MIN_US {
                    self.say(step)
                } else if waited_us >= MOVE_MAX_US {
                    self.failed = Some(symbol);
                    self.say(step)
                } else {
                    Vec::new()
                }
            }
            Phase::Saying { elapsed_us, .. } if running && elapsed_us >= stay_us(self.speed) => self.advance(view),
            Phase::Ended { held_us } if held_us >= END_HOLD_US => {
                self.clear();
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// What the bubble shows now; `None` when there is no sentence to show.
    pub fn bubble(&self) -> Option<Bubble<'_>> {
        let (step, shown, waiting, ended) = match self.phase {
            Phase::Moving { step, .. } => (step, 0, true, false),
            Phase::Saying { step, reveal_us, .. } => {
                let letters = self.steps[step].say.chars().count();
                (
                    step,
                    usize::try_from(reveal_us / LETTER_US)
                        .unwrap_or(usize::MAX)
                        .min(letters),
                    false,
                    false,
                )
            }
            Phase::Ended { .. } => {
                let last = self.steps.len().checked_sub(1)?;
                (last, self.steps[last].say.chars().count(), false, true)
            }
            _ => return None,
        };
        Some(Bubble {
            text: &self.steps[step].say,
            shown,
            index: step,
            total: self.steps.len(),
            paused: self.paused,
            waiting,
            ended,
            can_prev: step > 0,
        })
    }

    /// The next time `tick` has something to do, in microseconds; `None` when it has nothing to do
    /// until something is called.
    pub fn next_wake_us(&self, now: u64) -> Option<u64> {
        match self.phase {
            Phase::Idle | Phase::Asking => None,
            Phase::Preparing { waited_us } => Some(now + 1_000_000 - waited_us % 1_000_000),
            Phase::Moving { .. } => self.paused.is_none().then_some(now + MOVE_POLL_US),
            Phase::Saying {
                step,
                elapsed_us,
                reveal_us,
            } => {
                let letters = u64::try_from(self.steps[step].say.chars().count()).unwrap_or(u64::MAX);
                let revealing = reveal_us < letters.saturating_mul(LETTER_US);
                if self.paused.is_some() {
                    return revealing.then_some(now + LETTER_US);
                }
                let left = stay_us(self.speed).saturating_sub(elapsed_us);
                let wake = if revealing { left.min(LETTER_US) } else { left };
                Some(now + wake.max(1))
            }
            Phase::Ended { held_us } => Some(now + END_HOLD_US.saturating_sub(held_us).max(1)),
        }
    }
}

#[cfg(test)]
mod tests {
    use kunlun_client::Price;

    use super::*;

    const S: u64 = 1_000_000;
    /// The stay of a sentence at the normal speed.
    const STAY: u64 = 5 * S;

    fn step(symbol: Option<&str>, say: &str) -> Step {
        Step {
            symbol: symbol.map(str::to_string),
            say: say.to_string(),
            mood: None,
            draws: Vec::new(),
            again: Vec::new(),
        }
    }

    /// A sentence of ten letters.
    fn ten(symbol: &str) -> Step {
        step(Some(symbol), "一二三四五六七八九十")
    }

    fn line(price: &str) -> Planned {
        Planned::level(price.parse::<Price>().unwrap(), "线", super::super::Role::Neutral)
    }

    fn there(symbol: &str) -> View<'_> {
        View {
            chart_symbol: Some(symbol),
            projection_symbol: Some(symbol),
        }
    }

    fn nowhere() -> View<'static> {
        View::default()
    }

    /// Three sentences of ten letters each on one symbol.
    fn three() -> Vec<Step> {
        (0..3)
            .map(|n| step(Some("600036"), &format!("这是第{n}句话一二三四")))
            .collect()
    }

    #[test]
    fn every_sentence_stays_five_seconds_times_the_speed() {
        assert_eq!(stay_us(Speed::Normal), 5_000_000);
        assert_eq!(stay_us(Speed::Slow), 6_500_000);
        assert_eq!(stay_us(Speed::Fast), 3_750_000);
        // Short or long, with drawings or without: the same stay, and all letters are there long
        // before it is over.
        let mut drawing = step(Some("600036"), &"字".repeat(super::super::SAY_MAX));
        drawing.draws = vec![line("24.50"), line("24.60")];
        let steps = vec![step(Some("600036"), "短。"), drawing, ten("600036")];
        let view = there("600036");
        let mut p = Player::new();
        p.begin(0, steps, false, &view);
        for n in 1..=2_u64 {
            p.tick(n * STAY - 1, &view);
            let bubble = p.bubble().unwrap();
            assert_eq!(bubble.index as u64, n - 1);
            assert_eq!(bubble.shown, bubble.text.chars().count());
            p.tick(n * STAY, &view);
            assert_eq!(p.step_index(), Some(n as usize));
        }
    }

    #[test]
    fn the_sentences_follow_each_other_by_their_stays_and_the_end_is_told_once() {
        let mut p = Player::new();
        let view = there("600036");
        let fx = p.begin(0, three(), false, &view);
        assert!(fx.is_empty(), "nothing to draw or say besides the sentence itself");
        assert_eq!(p.step_index(), Some(0));
        assert!(p.tick(STAY - 1, &view).is_empty());
        assert_eq!(p.step_index(), Some(0));
        p.tick(STAY, &view);
        assert_eq!(p.step_index(), Some(1));
        p.tick(2 * STAY, &view);
        assert_eq!(p.step_index(), Some(2));
        let fx = p.tick(3 * STAY, &view);
        assert_eq!(fx, [Effect::Finished(End::Done)]);
        assert!(p.is_ended() && p.is_active() && !p.is_playing());
        let bubble = p.bubble().unwrap();
        assert!(bubble.ended && bubble.index == 2 && bubble.shown == bubble.text.chars().count());
        assert!(p.tick(3 * STAY + END_HOLD_US - 1, &view).is_empty());
        assert!(p.is_active());
        assert!(p.tick(3 * STAY + END_HOLD_US, &view).is_empty());
        assert!(!p.is_active() && p.bubble().is_none() && p.steps().is_empty());
    }

    #[test]
    fn a_late_call_passes_one_sentence_and_not_all_of_them() {
        let mut p = Player::new();
        let view = there("600036");
        p.begin(0, three(), false, &view);
        p.tick(60 * S, &view);
        assert_eq!(p.step_index(), Some(1));
    }

    #[test]
    fn the_letters_appear_twenty_five_to_the_second() {
        let mut p = Player::new();
        let view = there("600036");
        p.begin(0, three(), false, &view);
        assert_eq!(p.bubble().unwrap().shown, 0);
        p.tick(400_000, &view);
        assert_eq!(
            p.bubble().unwrap().shown,
            10,
            "all ten letters of the sentence by 0.4 seconds"
        );
        let mut q = Player::new();
        q.begin(0, vec![step(None, &"字".repeat(40))], false, &view);
        q.tick(800_000, &view);
        let b = q.bubble().unwrap();
        assert_eq!((b.shown, b.total, b.index, b.can_prev), (20, 1, 0, false));
        q.tick(2 * S, &view);
        assert_eq!(q.bubble().unwrap().shown, 40);
    }

    #[test]
    fn drawings_mood_and_the_point_come_when_the_sentence_begins_and_only_the_first_time() {
        let mut first = step(Some("600036"), "看这条线，它很关键。");
        first.draws = vec![line("24.50")];
        first.mood = Some(Mood::Worried);
        first.again = vec![DrawRef { step: 0, draw: 0 }];
        let steps = vec![
            first.clone(),
            step(Some("600036"), "下一句。"),
            step(Some("600036"), "再下一句。"),
        ];
        let mut p = Player::new();
        let view = there("600036");
        let fx = p.begin(0, steps, false, &view);
        assert_eq!(
            fx,
            [
                Effect::Face(Mood::Worried),
                Effect::Draw {
                    symbol: "600036".into(),
                    step: 0,
                    draws: first.draws.clone()
                },
                Effect::Again(first.again.clone()),
                Effect::Point {
                    symbol: "600036".into(),
                    price: 24.5
                },
            ]
        );
        p.next(S, &view);
        let fx = p.prev(2 * S, &view);
        assert_eq!(
            fx,
            [
                Effect::Face(Mood::Worried),
                Effect::Again(first.again.clone()),
                Effect::Point {
                    symbol: "600036".into(),
                    price: 24.5
                }
            ],
            "back again: her hand points again, the drawings stay and none are made twice"
        );
        assert_eq!(p.step_index(), Some(0));
    }

    #[test]
    fn a_sentence_about_an_earlier_drawing_points_at_it_while_the_chart_is_on_its_symbol() {
        let named = vec![DrawRef { step: 0, draw: 0 }];
        let mut first = step(Some("600036"), "这条线很关键。");
        first.draws = vec![line("24.50")];
        let mut second = step(Some("600036"), "你看这条线。");
        second.again = named.clone();
        let mut other = step(Some("600887"), "跟刚才那条线一样。");
        other.again = named.clone();
        let mut p = Player::new();
        p.begin(0, vec![first, second, other], false, &there("600036"));
        assert_eq!(
            p.next(S, &there("600036")),
            [
                Effect::Again(named.clone()),
                Effect::Point {
                    symbol: "600036".into(),
                    price: 24.5
                }
            ]
        );
        // The line is on the other chart: its price means nothing on this one.
        p.next(2 * S, &there("600036"));
        assert_eq!(p.tick(2 * S + MOVE_MIN_US, &there("600887")), [Effect::Again(named)]);
    }

    #[test]
    fn another_symbol_turns_the_chart_and_waits_for_it_not_less_than_0_6_and_not_more_than_6_seconds() {
        let steps = vec![ten("600036"), ten("600887"), ten("600887")];
        let mut p = Player::new();
        p.begin(0, steps.clone(), false, &there("600036"));
        let fx = p.tick(STAY, &there("600036"));
        assert_eq!(fx, [Effect::PickSymbol("600887".into())]);
        assert!(p.bubble().unwrap().waiting);
        // The chart is there at once: still 0.6 seconds are waited.
        assert!(p.tick(STAY + 300_000, &there("600887")).is_empty());
        assert!(p.bubble().unwrap().waiting);
        // The chart is there but not its objects.
        let half = View {
            chart_symbol: Some("600887"),
            projection_symbol: Some("600036"),
        };
        assert!(p.tick(STAY + 900_000, &half).is_empty());
        assert!(p.bubble().unwrap().waiting);
        p.tick(STAY + 950_000, &there("600887"));
        assert!(!p.bubble().unwrap().waiting);
        assert_eq!(p.step_index(), Some(1));
        // The next sentence is on the same symbol: no turn, no wait.
        let t = STAY + 950_000;
        let fx = p.tick(t + STAY, &there("600887"));
        assert!(fx.is_empty() && p.step_index() == Some(2) && !p.bubble().unwrap().waiting);
    }

    #[test]
    fn a_chart_that_does_not_come_is_given_up_after_six_seconds_and_its_drawings_are_not_made() {
        let mut drawn = step(Some("600887"), "说这只，这里有一条线。");
        drawn.draws = vec![line("24.50")];
        let steps = vec![ten("600036"), drawn, step(Some("600887"), "又说这只。")];
        let mut p = Player::new();
        p.begin(0, steps, false, &there("600036"));
        let fx = p.tick(STAY, &there("600036"));
        assert_eq!(fx, [Effect::PickSymbol("600887".into())]);
        let stuck = there("600036");
        let mut t = STAY;
        while t < STAY + 5_900_000 {
            t += 100_000;
            assert!(p.tick(t, &stuck).is_empty());
            assert!(p.bubble().unwrap().waiting);
        }
        let fx = p.tick(STAY + MOVE_MAX_US, &stuck);
        assert!(fx.is_empty(), "no drawing, no point: {fx:?}");
        assert!(!p.bubble().unwrap().waiting && p.step_index() == Some(1));
        // The sentence after it is on the same symbol: the chart is not waited for again.
        let after = STAY + MOVE_MAX_US;
        p.tick(after + STAY, &stuck);
        assert_eq!(p.step_index(), Some(2));
        assert!(!p.bubble().unwrap().waiting);
    }

    #[test]
    fn a_pause_holds_the_stay_and_the_wait_but_the_letters_finish_and_going_on_goes_on_from_there() {
        let mut p = Player::new();
        let view = there("600036");
        p.begin(0, three(), false, &view);
        p.tick(1_000_000, &view);
        p.pause(1_000_000, PauseBy::Form);
        assert_eq!(p.paused(), Some(PauseBy::Form));
        p.pause(1_500_000, PauseBy::Player);
        assert_eq!(p.paused(), Some(PauseBy::Form), "the first reason stays");
        p.tick(100 * S, &view);
        assert_eq!(p.step_index(), Some(0));
        assert_eq!(p.bubble().unwrap().shown, 10, "the letters are all there");
        assert!(p.resume(100 * S, &view).is_empty());
        p.tick(104 * S - 1, &view);
        assert_eq!(p.step_index(), Some(0), "four seconds were left of five");
        p.tick(104 * S, &view);
        assert_eq!(p.step_index(), Some(1));
        assert!(p.toggle_pause(105 * S, &view).is_empty());
        assert_eq!(p.paused(), Some(PauseBy::Player));
        assert!(p.toggle_pause(106 * S, &view).is_empty());
        assert_eq!(p.paused(), None);
    }

    #[test]
    fn a_pause_holds_the_wait_for_the_chart_too_and_nothing_else_can_be_paused() {
        let steps = vec![ten("600036"), ten("600887")];
        let mut p = Player::new();
        p.pause(0, PauseBy::Player);
        assert_eq!(p.paused(), None, "nothing to pause");
        p.begin(0, steps, false, &there("600036"));
        p.tick(STAY, &there("600036"));
        p.pause(STAY, PauseBy::Symbol);
        p.tick(30 * S, &there("600887"));
        assert!(
            p.bubble().unwrap().waiting,
            "paused: it does not come to the end of the wait"
        );
        assert!(p.next_wake_us(30 * S).is_none());
        assert!(p.resume(30 * S, &there("600887")).is_empty());
        p.tick(30 * S + MOVE_MIN_US, &there("600887"));
        assert!(!p.bubble().unwrap().waiting);
    }

    #[test]
    fn a_sentence_the_player_went_to_stays_its_whole_time_and_the_next_comes_by_itself() {
        let mut p = Player::new();
        let view = there("600036");
        p.begin(0, three(), false, &view);
        p.next(S, &view);
        assert_eq!(p.step_index(), Some(1));
        p.tick(S + STAY - 1, &view);
        assert_eq!(p.step_index(), Some(1), "the stay counts from when it was gone to");
        p.tick(S + STAY, &view);
        assert_eq!(p.step_index(), Some(2), "nothing has to be pressed again");
        p.prev(S + STAY, &view);
        p.tick(S + 2 * STAY, &view);
        assert_eq!(p.step_index(), Some(2), "after the one before it too");
    }

    #[test]
    fn next_and_previous_move_by_a_sentence_the_last_next_ends_and_the_first_previous_stays() {
        let mut p = Player::new();
        let view = there("600036");
        p.begin(0, three(), false, &view);
        assert!(p.prev(S, &view).is_empty());
        assert_eq!(p.step_index(), Some(0));
        p.next(2 * S, &view);
        p.next(3 * S, &view);
        assert_eq!(p.step_index(), Some(2));
        p.prev(4 * S, &view);
        assert_eq!(p.step_index(), Some(1));
        p.next(5 * S, &view);
        assert_eq!(p.next(6 * S, &view), [Effect::Finished(End::Done)]);
        assert!(p.is_ended());
        assert!(
            p.next(7 * S, &view).is_empty() && p.prev(7 * S, &view).is_empty(),
            "nothing to turn once it is over"
        );
    }

    #[test]
    fn next_into_another_symbol_turns_the_chart_and_previous_turns_it_back() {
        let steps = vec![step(Some("600036"), "第一句话。"), step(Some("600887"), "第二句话。")];
        let mut p = Player::new();
        p.begin(0, steps, false, &there("600036"));
        assert_eq!(p.next(S, &there("600036")), [Effect::PickSymbol("600887".into())]);
        assert!(p.bubble().unwrap().waiting);
        assert_eq!(p.prev(2 * S, &there("600887")), [Effect::PickSymbol("600036".into())]);
    }

    #[test]
    fn begin_can_ask_first_and_the_answer_starts_it_or_ends_it_with_nothing_said() {
        let view = there("600036");
        let mut p = Player::new();
        assert!(p.begin(0, three(), true, &view).is_empty());
        assert!(p.is_asking() && p.bubble().is_none());
        assert!(
            p.tick(10 * S, &view).is_empty(),
            "no clock runs while it waits to be asked"
        );
        assert_eq!(p.answer(20 * S, false, &view), [Effect::Finished(End::Declined)]);
        assert!(!p.is_active());
        p.begin(0, three(), true, &view);
        p.answer(30 * S, true, &view);
        assert_eq!(p.step_index(), Some(0));
        p.tick(30 * S + STAY - 1, &view);
        assert_eq!(p.step_index(), Some(0), "the stay counts from the answer");
        assert!(p.answer(35 * S, true, &view).is_empty(), "no question is open");
    }

    #[test]
    fn asking_again_from_a_pause_keeps_the_place_and_a_no_ends_it() {
        let view = there("600036");
        let mut p = Player::new();
        p.begin(0, three(), false, &view);
        p.next(S, &view);
        p.pause(S, PauseBy::Form);
        p.ask(2 * S);
        assert!(p.is_asking() && p.paused().is_none());
        p.answer(3 * S, true, &view);
        assert_eq!(p.step_index(), Some(1), "back where it was");
        assert!(p.is_playing());
        p.pause(3 * S, PauseBy::Form);
        p.ask(4 * S);
        assert_eq!(p.answer(5 * S, false, &view), [Effect::Finished(End::Declined)]);
        assert!(!p.is_active());
        p.ask(6 * S);
        assert!(!p.is_asking(), "only a pause can be asked again");
    }

    #[test]
    fn waiting_for_a_script_counts_the_time_and_can_be_stopped() {
        let mut p = Player::new();
        assert!(p.prepare(10 * S).is_empty());
        assert!(p.is_preparing());
        p.tick(22 * S, &nowhere());
        assert_eq!(p.waited_us(), 12 * S);
        assert_eq!(p.next_wake_us(22 * S), Some(23 * S));
        assert_eq!(p.stop(23 * S), [Effect::Finished(End::Stopped)]);
        assert!(!p.is_active() && p.waited_us() == 0);
        // The script comes and replaces the wait.
        p.prepare(30 * S);
        p.begin(35 * S, three(), false, &there("600036"));
        assert_eq!(p.step_index(), Some(0));
        // Asking for another while one is on stops that one first.
        let fx = p.prepare(36 * S);
        assert_eq!(fx, [Effect::Finished(End::Stopped)]);
    }

    #[test]
    fn stopping_ends_what_plays_quietly_ends_a_held_end_and_reset_says_nothing() {
        let view = there("600036");
        let mut p = Player::new();
        assert!(p.stop(0).is_empty());
        p.begin(0, three(), false, &view);
        assert_eq!(p.stop(S), [Effect::Finished(End::Stopped)]);
        assert!(p.steps().is_empty());
        p.begin(0, three(), false, &view);
        p.next(0, &view);
        p.next(0, &view);
        p.next(0, &view);
        assert!(p.is_ended());
        assert!(p.stop(S).is_empty(), "the end was told already");
        assert!(!p.is_active());
        p.begin(0, three(), false, &view);
        p.reset();
        assert!(!p.is_active());
        assert_eq!(
            p.begin(0, Vec::new(), false, &view),
            [Effect::Finished(End::Stopped)],
            "nothing to play"
        );
    }

    #[test]
    fn the_next_wake_is_the_next_letter_the_end_of_the_stay_or_the_end_of_the_hold() {
        let view = there("600036");
        let mut p = Player::new();
        assert_eq!(p.next_wake_us(0), None);
        p.begin(0, three(), false, &view);
        assert_eq!(p.next_wake_us(0), Some(40_000), "the next letter");
        p.tick(S, &view);
        assert_eq!(
            p.next_wake_us(S),
            Some(STAY),
            "all letters are there: the end of the stay"
        );
        p.pause(S, PauseBy::Player);
        assert_eq!(p.next_wake_us(S), None);
        p.resume(S, &view);
        p.next(S, &view);
        p.next(S, &view);
        p.next(S, &view);
        assert_eq!(p.next_wake_us(2 * S), Some(2 * S + END_HOLD_US));
        p.tick(3 * S, &view);
        assert_eq!(
            p.next_wake_us(3 * S),
            Some(3 * S + END_HOLD_US - 2 * S),
            "two seconds of the hold have gone"
        );
        // Waiting for the chart: look often.
        let two = vec![step(Some("600036"), "第一句话。"), step(Some("600887"), "第二句话。")];
        let mut q = Player::new();
        q.begin(0, two, false, &there("600036"));
        q.next(0, &there("600036"));
        assert_eq!(q.next_wake_us(0), Some(MOVE_POLL_US));
    }

    #[test]
    fn a_step_without_a_symbol_does_not_move_the_chart() {
        let steps = vec![step(None, "开场白。"), step(Some("600036"), "说这只。")];
        let mut p = Player::new();
        assert!(p.begin(0, steps, false, &nowhere()).is_empty());
        assert!(!p.bubble().unwrap().waiting);
        assert_eq!(p.next(S, &nowhere()), [Effect::PickSymbol("600036".into())]);
    }

    #[test]
    fn the_speed_changes_the_stay_of_the_sentence_that_is_on() {
        let view = there("600036");
        let mut p = Player::new();
        p.set_speed(Speed::Fast);
        assert_eq!(p.speed(), Speed::Fast);
        p.begin(0, three(), false, &view);
        p.tick(3_750_000, &view);
        assert_eq!(p.step_index(), Some(1), "5 × 0.75 = 3.75 seconds");
    }

    /// Two sentences about two symbols, the second with a drawing.
    fn two_symbols() -> Vec<Step> {
        let mut second = ten("600887");
        second.draws = vec![line("24.50")];
        vec![ten("600036"), second]
    }

    #[test]
    fn going_on_after_a_pause_turns_a_chart_the_player_turned_and_starts_the_sentence_over() {
        let mut p = Player::new();
        p.begin(0, two_symbols(), false, &there("600036"));
        p.tick(STAY, &there("600036"));
        assert_eq!(p.step_index(), Some(1));
        p.tick(STAY + MOVE_MIN_US, &there("600887"));
        assert!(matches!(p.bubble(), Some(b) if !b.waiting));
        p.tick(STAY + S, &there("600887"));
        // Paused on the second sentence, the player turns the chart to another symbol.
        p.pause(STAY + S, PauseBy::Symbol);
        p.tick(10 * S, &there("000651"));
        let fx = p.resume(10 * S, &there("000651"));
        assert_eq!(fx, [Effect::PickSymbol("600887".into())]);
        assert!(p.bubble().unwrap().waiting, "the sentence waits for the chart again");
        p.tick(10 * S + MOVE_MIN_US, &there("600887"));
        let bubble = p.bubble().unwrap();
        assert!(!bubble.waiting && bubble.shown == 0, "the sentence starts over");
        // Its drawing was made once, and is not made again when the sentence is said again.
        p.pause(11 * S, PauseBy::Symbol);
        let fx = p.resume(12 * S, &there("000651"));
        assert_eq!(fx, [Effect::PickSymbol("600887".into())]);
        let fx = p.tick(12 * S + MOVE_MIN_US, &there("600887"));
        assert!(
            fx.iter().all(|e| !matches!(e, Effect::Draw { .. })),
            "no second drawing: {fx:?}"
        );
    }

    #[test]
    fn going_on_waits_on_for_a_chart_that_is_on_the_symbol_and_turns_one_that_is_not_while_waiting() {
        let mut p = Player::new();
        p.begin(0, two_symbols(), false, &there("600036"));
        p.next(S, &there("600036"));
        assert!(p.bubble().unwrap().waiting);
        p.pause(S, PauseBy::Form);
        // The chart is on the symbol already: nothing is asked for, the wait goes on.
        assert!(p.resume(2 * S, &there("600887")).is_empty());
        p.pause(2 * S, PauseBy::Form);
        // The chart was turned away: it is asked for again and the wait begins anew.
        p.tick(3 * S, &there("600887"));
        let fx = p.resume(3 * S, &there("000651"));
        assert_eq!(fx, [Effect::PickSymbol("600887".into())]);
        p.tick(3 * S + MOVE_MAX_US - 1, &there("000651"));
        assert!(p.bubble().unwrap().waiting, "a full wait counts from the second ask");
        p.tick(3 * S + MOVE_MAX_US, &there("000651"));
        assert!(!p.bubble().unwrap().waiting);
    }

    #[test]
    fn the_answer_that_goes_on_checks_the_chart_too_and_a_sentence_without_a_symbol_is_left_alone() {
        let mut p = Player::new();
        p.begin(0, two_symbols(), false, &there("600036"));
        p.pause(S, PauseBy::Form);
        p.ask(2 * S);
        let fx = p.answer(3 * S, true, &there("000651"));
        assert_eq!(fx, [Effect::PickSymbol("600036".into())]);
        assert!(p.bubble().unwrap().waiting);
        let mut q = Player::new();
        q.begin(0, vec![step(None, "开场白。")], false, &nowhere());
        q.pause(S, PauseBy::Dialog);
        assert!(q.resume(2 * S, &there("000651")).is_empty());
    }
}
