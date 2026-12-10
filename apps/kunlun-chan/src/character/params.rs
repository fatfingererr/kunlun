//! The character's parameters: trust, confidence and calm (shown) and fatigue (hidden), each
//! 0 to 100. They change only through [`Params::apply`], [`Params::on_bar`] and
//! [`Params::on_day`], by the amounts in [`Deltas`]; nothing the model says reaches them.

use serde::{Deserialize, Serialize};

/// Highest value of a parameter.
const MAX: f32 = 100.0;
/// The version written to `state.json`.
const VERSION: u32 = 1;

/// What an event adds to the three shown parameters.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Effect {
    pub trust: f32,
    pub confidence: f32,
    pub calm: f32,
}

impl Effect {
    const fn new(trust: f32, confidence: f32, calm: f32) -> Self {
        Effect {
            trust,
            confidence,
            calm,
        }
    }
}

/// An [`Effect`] as a pack writes it: a key that is missing keeps the built-in value.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(default)]
pub struct PartialEffect {
    trust: Option<f32>,
    confidence: Option<f32>,
    calm: Option<f32>,
}

impl PartialEffect {
    fn over(self, base: Effect) -> Effect {
        Effect {
            trust: self.trust.unwrap_or(base.trust),
            confidence: self.confidence.unwrap_or(base.confidence),
            calm: self.calm.unwrap_or(base.calm),
        }
    }
}

/// A profitable exit of her decision: confidence grows with the R gained, up to a cap.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(default)]
pub struct ProfitExit {
    /// Confidence per R
    pub confidence_per_r: f32,
    /// The most R that counts
    pub r_cap: f32,
    /// Calm gained
    pub calm: f32,
}

impl Default for ProfitExit {
    fn default() -> Self {
        ProfitExit {
            confidence_per_r: 3.0,
            r_cap: 3.0,
            calm: 2.0,
        }
    }
}

/// A lot of hers closed at a loss; the more losses in a row, the less calm.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(default)]
pub struct StopOut {
    pub confidence: f32,
    pub calm: f32,
    /// Added to calm for each loss in the row beyond the first
    pub calm_per_extra_loss: f32,
}

impl Default for StopOut {
    fn default() -> Self {
        StopOut {
            confidence: -4.0,
            calm: -5.0,
            calm_per_extra_loss: -2.0,
        }
    }
}

/// A gap or a breakout on volume: calm drops and comes back after a while.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(default)]
pub struct GapDelta {
    pub calm: f32,
    /// Minutes until the drop is taken back
    pub recover_minutes: u32,
}

impl Default for GapDelta {
    fn default() -> Self {
        GapDelta {
            calm: -3.0,
            recover_minutes: 30,
        }
    }
}

/// How the parameters fall back toward their resting values with every 5-minute bar.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(default)]
pub struct DriftCfg {
    pub trust_to: f32,
    pub trust_rate: f32,
    pub confidence_to: f32,
    pub confidence_rate: f32,
    pub calm_to: f32,
    pub calm_rate: f32,
}

impl Default for DriftCfg {
    fn default() -> Self {
        DriftCfg {
            trust_to: 50.0,
            trust_rate: 0.005,
            confidence_to: 50.0,
            confidence_rate: 0.005,
            calm_to: 60.0,
            calm_rate: 0.01,
        }
    }
}

/// What a new trading day does.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(default)]
pub struct DayStartCfg {
    /// Calm added at the open
    pub calm_bonus: f32,
}

impl Default for DayStartCfg {
    fn default() -> Self {
        DayStartCfg { calm_bonus: 10.0 }
    }
}

/// Every amount the parameters change by.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Deltas {
    pub profit_exit: ProfitExit,
    pub stop_out: StopOut,
    /// She decided, the player followed within three bars and won
    pub player_followed_and_won: Effect,
    /// The player ignored her warning and lost
    pub player_ignored_warning_and_lost: Effect,
    /// The player took her advice from the chat
    pub player_took_advice: Effect,
    /// The player chased the price and lost
    pub player_chased_and_lost: Effect,
    /// Her order was cancelled by the player or another terminal
    pub order_cancelled_by_other: Effect,
    /// The position she just opened was sold by someone else
    pub position_sold_by_other: Effect,
    /// A symbol she put on the watch list paid off
    pub watch_paid_off: Effect,
    /// The server rejected her order
    pub order_rejected: Effect,
    pub gap_or_breakout: GapDelta,
    pub drift: DriftCfg,
    pub day_start: DayStartCfg,
}

impl Default for Deltas {
    fn default() -> Self {
        Deltas {
            profit_exit: ProfitExit::default(),
            stop_out: StopOut::default(),
            player_followed_and_won: Effect::new(4.0, 1.0, 0.0),
            player_ignored_warning_and_lost: Effect::new(-3.0, 0.0, -2.0),
            player_took_advice: Effect::new(2.0, 0.0, 0.0),
            player_chased_and_lost: Effect::new(-2.0, 0.0, -1.0),
            order_cancelled_by_other: Effect::new(-1.0, 0.0, -2.0),
            position_sold_by_other: Effect::new(-2.0, 0.0, -3.0),
            watch_paid_off: Effect::new(0.0, 2.0, 0.0),
            order_rejected: Effect::new(0.0, -1.0, -1.0),
            gap_or_breakout: GapDelta::default(),
            drift: DriftCfg::default(),
            day_start: DayStartCfg::default(),
        }
    }
}

/// The `[deltas.*]` tables of a pack.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct DeltasFile {
    profit_exit: ProfitExit,
    stop_out: StopOut,
    player_followed_and_won: PartialEffect,
    player_ignored_warning_and_lost: PartialEffect,
    player_took_advice: PartialEffect,
    player_chased_and_lost: PartialEffect,
    order_cancelled_by_other: PartialEffect,
    position_sold_by_other: PartialEffect,
    watch_paid_off: PartialEffect,
    order_rejected: PartialEffect,
    gap_or_breakout: GapDelta,
}

impl DeltasFile {
    /// The deltas with the built-in value for every key the pack left out.
    pub fn resolve(self, drift: DriftCfg, day_start: DayStartCfg) -> Deltas {
        let d = Deltas::default();
        Deltas {
            profit_exit: self.profit_exit,
            stop_out: self.stop_out,
            player_followed_and_won: self.player_followed_and_won.over(d.player_followed_and_won),
            player_ignored_warning_and_lost: self
                .player_ignored_warning_and_lost
                .over(d.player_ignored_warning_and_lost),
            player_took_advice: self.player_took_advice.over(d.player_took_advice),
            player_chased_and_lost: self.player_chased_and_lost.over(d.player_chased_and_lost),
            order_cancelled_by_other: self.order_cancelled_by_other.over(d.order_cancelled_by_other),
            position_sold_by_other: self.position_sold_by_other.over(d.position_sold_by_other),
            watch_paid_off: self.watch_paid_off.over(d.watch_paid_off),
            order_rejected: self.order_rejected.over(d.order_rejected),
            gap_or_breakout: self.gap_or_breakout,
            drift,
            day_start,
        }
    }
}

/// Something that happened and moves the parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ParamEvent {
    /// A trade she decided closed in profit, `r` R gained
    ProfitExit {
        r: f32,
    },
    /// A lot of hers closed at a loss (the `stop_out` deltas)
    StopOut,
    PlayerFollowedAndWon,
    PlayerIgnoredWarningAndLost,
    PlayerTookAdvice,
    PlayerChasedAndLost,
    OrderCancelledByOther,
    PositionSoldByOther,
    WatchPaidOff,
    OrderRejected,
    /// A gap or a breakout at `at_us` (unix microseconds)
    GapOrBreakout {
        at_us: u64,
    },
}

/// The parameters and the streaks that go with them.
#[derive(Debug, Clone, PartialEq)]
pub struct Params {
    /// How far the player's word counts
    pub trust: f32,
    /// How sure she is of herself
    pub confidence: f32,
    /// How steady she is; low shows the frustrated clip
    pub calm: f32,
    /// Hidden; back to zero every day
    pub fatigue: f32,
    /// Profitable exits in a row
    pub win_streak: u32,
    /// Stop-outs in a row
    pub loss_streak: u32,
    /// The trading day last started, `YYYYMMDD` (0: none yet)
    pub day: u32,
    /// Calm taken by gaps that is not yet given back
    pub calm_dip: f32,
    /// When the dip is given back (unix microseconds)
    pub calm_dip_until_us: Option<u64>,
    dirty: bool,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            trust: 50.0,
            confidence: 50.0,
            calm: 60.0,
            fatigue: 0.0,
            win_streak: 0,
            loss_streak: 0,
            day: 0,
            calm_dip: 0.0,
            calm_dip_until_us: None,
            dirty: false,
        }
    }
}

fn clamp(v: f32) -> f32 {
    if v.is_nan() {
        0.0
    } else {
        v.clamp(0.0, MAX)
    }
}

/// Moves `value` toward `target` by `rate` of the distance.
fn toward(value: f32, target: f32, rate: f32) -> f32 {
    value + (target - value) * rate
}

impl Params {
    fn add(&mut self, e: Effect) {
        self.trust = clamp(self.trust + e.trust);
        self.confidence = clamp(self.confidence + e.confidence);
        self.calm = clamp(self.calm + e.calm);
    }

    /// Applies the event `e`: its amounts, the clamp to 0..=100 and the streaks.
    pub fn apply(&mut self, e: ParamEvent, d: &Deltas) {
        match e {
            ParamEvent::ProfitExit { r } => {
                let p = d.profit_exit;
                self.win_streak += 1;
                self.loss_streak = 0;
                self.add(Effect::new(
                    0.0,
                    p.confidence_per_r * r.max(0.0).min(p.r_cap.max(0.0)),
                    p.calm,
                ));
            }
            ParamEvent::StopOut => {
                let s = d.stop_out;
                self.loss_streak += 1;
                self.win_streak = 0;
                let extra = s.calm_per_extra_loss * (self.loss_streak - 1) as f32;
                self.add(Effect::new(0.0, s.confidence, s.calm + extra));
            }
            ParamEvent::PlayerFollowedAndWon => self.add(d.player_followed_and_won),
            ParamEvent::PlayerIgnoredWarningAndLost => self.add(d.player_ignored_warning_and_lost),
            ParamEvent::PlayerTookAdvice => self.add(d.player_took_advice),
            ParamEvent::PlayerChasedAndLost => self.add(d.player_chased_and_lost),
            ParamEvent::OrderCancelledByOther => self.add(d.order_cancelled_by_other),
            ParamEvent::PositionSoldByOther => self.add(d.position_sold_by_other),
            ParamEvent::WatchPaidOff => self.add(d.watch_paid_off),
            ParamEvent::OrderRejected => self.add(d.order_rejected),
            ParamEvent::GapOrBreakout { at_us } => {
                let before = self.calm;
                self.add(Effect::new(0.0, 0.0, d.gap_or_breakout.calm));
                // Only what was really taken is given back.
                self.calm_dip += before - self.calm;
                let until = at_us.saturating_add(u64::from(d.gap_or_breakout.recover_minutes) * 60_000_000);
                self.calm_dip_until_us = Some(self.calm_dip_until_us.map_or(until, |u| u.max(until)));
            }
        }
        self.dirty = true;
    }

    /// One 5-minute bar of the session at `now_us`: every parameter moves toward its resting value,
    /// and a due gap dip is given back.
    pub fn on_bar(&mut self, now_us: u64, d: &Deltas) {
        let r = d.drift;
        self.trust = clamp(toward(self.trust, r.trust_to, r.trust_rate));
        self.confidence = clamp(toward(self.confidence, r.confidence_to, r.confidence_rate));
        self.calm = clamp(toward(self.calm, r.calm_to, r.calm_rate));
        self.dirty = true;
        self.recover(now_us);
    }

    /// Gives back the calm a gap took once its time has come.
    pub fn recover(&mut self, now_us: u64) {
        if self.calm_dip_until_us.is_some_and(|u| now_us >= u) {
            self.calm = clamp(self.calm + self.calm_dip);
            self.calm_dip = 0.0;
            self.calm_dip_until_us = None;
            self.dirty = true;
        }
    }

    /// A trading day starts. Returns whether it is a new one: fatigue goes back to zero and calm
    /// gains the opening bonus; trust, confidence and the streaks stay. The very first day a state
    /// sees only sets the day.
    pub fn on_day(&mut self, day: u32, d: &Deltas) -> bool {
        if day <= self.day {
            return false;
        }
        if self.day != 0 {
            self.fatigue = 0.0;
            self.calm = clamp(self.calm + d.day_start.calm_bonus);
        }
        self.day = day;
        self.dirty = true;
        true
    }

    /// Fatigue grows by `by`.
    pub fn tick_fatigue(&mut self, by: f32) {
        self.fatigue = clamp(self.fatigue + by);
        self.dirty = true;
    }

    /// Changed since the last save or load.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// The state was written.
    pub fn mark_saved(&mut self) {
        self.dirty = false;
    }

    /// The text of `state.json`.
    pub fn to_json(&self) -> String {
        let file = StateFile {
            version: VERSION,
            trust: self.trust,
            confidence: self.confidence,
            calm: self.calm,
            fatigue: self.fatigue,
            win_streak: self.win_streak,
            loss_streak: self.loss_streak,
            day: self.day,
            calm_dip: self.calm_dip,
            calm_dip_until_us: self.calm_dip_until_us,
        };
        let mut text = serde_json::to_string_pretty(&file).unwrap_or_default();
        text.push('\n');
        text
    }

    /// The parameters of the text of `state.json`; the reason when it is not one.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let file: StateFile = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if file.version != VERSION {
            return Err(format!("version {} is not {VERSION}", file.version));
        }
        Ok(Params {
            trust: clamp(file.trust),
            confidence: clamp(file.confidence),
            calm: clamp(file.calm),
            fatigue: clamp(file.fatigue),
            win_streak: file.win_streak,
            loss_streak: file.loss_streak,
            day: file.day,
            calm_dip: clamp(file.calm_dip),
            calm_dip_until_us: file.calm_dip_until_us,
            dirty: false,
        })
    }
}

#[derive(Serialize, Deserialize)]
struct StateFile {
    version: u32,
    trust: f32,
    confidence: f32,
    calm: f32,
    fatigue: f32,
    win_streak: u32,
    loss_streak: u32,
    day: u32,
    #[serde(default)]
    calm_dip: f32,
    #[serde(default)]
    calm_dip_until_us: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(trust: f32, confidence: f32, calm: f32) -> Params {
        Params {
            trust,
            confidence,
            calm,
            ..Params::default()
        }
    }

    fn shown(p: &Params) -> (f32, f32, f32) {
        (p.trust, p.confidence, p.calm)
    }

    #[test]
    fn params_apply_matches_the_table() {
        let d = Deltas::default();
        let run = |e: ParamEvent| {
            let mut p = at(50.0, 50.0, 50.0);
            p.apply(e, &d);
            shown(&p)
        };
        // A profitable exit: confidence 3 per R up to 3 R, calm +2.
        assert_eq!(run(ParamEvent::ProfitExit { r: 1.0 }), (50.0, 53.0, 52.0));
        assert_eq!(run(ParamEvent::ProfitExit { r: 5.0 }), (50.0, 59.0, 52.0));
        assert_eq!(run(ParamEvent::StopOut), (50.0, 46.0, 45.0));
        assert_eq!(run(ParamEvent::PlayerFollowedAndWon), (54.0, 51.0, 50.0));
        assert_eq!(run(ParamEvent::PlayerIgnoredWarningAndLost), (47.0, 50.0, 48.0));
        assert_eq!(run(ParamEvent::PlayerTookAdvice), (52.0, 50.0, 50.0));
        assert_eq!(run(ParamEvent::PlayerChasedAndLost), (48.0, 50.0, 49.0));
        assert_eq!(run(ParamEvent::OrderCancelledByOther), (49.0, 50.0, 48.0));
        assert_eq!(run(ParamEvent::PositionSoldByOther), (48.0, 50.0, 47.0));
        assert_eq!(run(ParamEvent::WatchPaidOff), (50.0, 52.0, 50.0));
        assert_eq!(run(ParamEvent::OrderRejected), (50.0, 49.0, 49.0));
        assert_eq!(run(ParamEvent::GapOrBreakout { at_us: 0 }), (50.0, 50.0, 47.0));
        // A loss in a row costs calm 2 more for every loss after the first.
        let mut p = at(50.0, 50.0, 60.0);
        for expected in [55.0, 48.0, 39.0] {
            p.apply(ParamEvent::StopOut, &d);
            assert_eq!(p.calm, expected);
        }
        assert_eq!(p.loss_streak, 3);
        p.apply(ParamEvent::ProfitExit { r: 0.5 }, &d);
        assert_eq!((p.loss_streak, p.win_streak), (0, 1));
        p.apply(ParamEvent::StopOut, &d);
        assert_eq!((p.loss_streak, p.win_streak), (1, 0));
        // The values stay between 0 and 100.
        let mut p = at(99.0, 99.0, 99.0);
        p.apply(ParamEvent::PlayerFollowedAndWon, &d);
        p.apply(ParamEvent::ProfitExit { r: 3.0 }, &d);
        assert_eq!(shown(&p), (100.0, 100.0, 100.0));
        let mut p = at(1.0, 1.0, 1.0);
        p.apply(ParamEvent::PositionSoldByOther, &d);
        p.apply(ParamEvent::StopOut, &d);
        assert_eq!(shown(&p), (0.0, 0.0, 0.0));
        assert!(p.is_dirty());
    }

    #[test]
    fn params_drift_moves_toward_the_targets_by_the_configured_rates() {
        let d = Deltas::default();
        let mut p = at(100.0, 0.0, 100.0);
        p.on_bar(0, &d);
        assert!((p.trust - 99.75).abs() < 1e-4, "{}", p.trust);
        assert!((p.confidence - 0.25).abs() < 1e-4, "{}", p.confidence);
        assert!((p.calm - 99.6).abs() < 1e-4, "{}", p.calm);
        // At the resting values nothing moves.
        let mut rest = at(50.0, 50.0, 60.0);
        rest.on_bar(0, &d);
        assert_eq!(shown(&rest), (50.0, 50.0, 60.0));
        // The rates come from the pack.
        let mut custom = d;
        custom.drift.calm_rate = 0.5;
        let mut p = at(50.0, 50.0, 100.0);
        p.on_bar(0, &custom);
        assert_eq!(p.calm, 80.0);
    }

    #[test]
    fn params_gap_dip_recovers_after_thirty_minutes() {
        let d = Deltas::default();
        let minute = 60_000_000u64;
        let mut p = at(50.0, 50.0, 60.0);
        p.apply(ParamEvent::GapOrBreakout { at_us: 10 * minute }, &d);
        assert_eq!(p.calm, 57.0);
        p.recover(39 * minute);
        assert_eq!(p.calm, 57.0, "not yet");
        p.recover(40 * minute);
        assert_eq!(p.calm, 60.0);
        assert_eq!(p.calm_dip_until_us, None);
        // Two gaps close together are given back together.
        p.apply(ParamEvent::GapOrBreakout { at_us: 100 * minute }, &d);
        p.apply(ParamEvent::GapOrBreakout { at_us: 110 * minute }, &d);
        assert_eq!(p.calm, 54.0);
        p.recover(139 * minute);
        assert_eq!(p.calm, 54.0);
        p.recover(140 * minute);
        assert_eq!(p.calm, 60.0);
        // Only what was taken comes back: calm at zero loses nothing and gets nothing.
        let mut p = at(50.0, 50.0, 0.0);
        p.apply(ParamEvent::GapOrBreakout { at_us: 0 }, &d);
        p.recover(40 * minute);
        assert_eq!(p.calm, 0.0);
    }

    #[test]
    fn params_new_day_resets_fatigue_adds_the_open_bonus_and_keeps_trust_and_confidence() {
        let d = Deltas::default();
        let mut p = at(70.0, 80.0, 40.0);
        p.fatigue = 33.0;
        p.win_streak = 2;
        // The first day a state sees only sets the day.
        assert!(p.on_day(20261207, &d));
        assert_eq!((p.fatigue, p.calm, p.day), (33.0, 40.0, 20261207));
        assert!(!p.on_day(20261207, &d), "the same day twice does nothing");
        assert!(!p.on_day(20261204, &d), "an earlier day does nothing");
        assert!(p.on_day(20261208, &d));
        assert_eq!(p.fatigue, 0.0);
        assert_eq!(p.calm, 50.0);
        assert_eq!((p.trust, p.confidence, p.win_streak), (70.0, 80.0, 2));
        p.calm = 95.0;
        p.on_day(20261209, &d);
        assert_eq!(p.calm, 100.0);
        p.tick_fatigue(2.0);
        p.tick_fatigue(1.0);
        assert_eq!(p.fatigue, 3.0);
    }

    #[test]
    fn params_state_json_round_trips_and_a_corrupt_file_gives_the_defaults() {
        let mut p = at(52.0, 61.0, 40.0);
        p.fatigue = 20.0;
        p.win_streak = 2;
        p.day = 20261208;
        p.calm_dip = 3.0;
        p.calm_dip_until_us = Some(1_700_000_000_000_000);
        let text = p.to_json();
        assert!(text.contains("\"version\": 1") && text.ends_with("}\n"), "{text}");
        let back = Params::from_json(&text).unwrap();
        assert_eq!(back, p);
        assert!(!back.is_dirty());
        // A file of the documented shape.
        let shape = r#"{ "version": 1, "trust": 52.0, "confidence": 61.0, "calm": 40.0, "fatigue": 20.0,
            "win_streak": 2, "loss_streak": 0, "day": 20261208, "calm_dip_until_us": null }"#;
        let q = Params::from_json(shape).unwrap();
        assert_eq!(
            (shown(&q), q.fatigue, q.win_streak, q.calm_dip),
            ((52.0, 61.0, 40.0), 20.0, 2, 0.0)
        );
        // Out-of-range values are clamped; a file that is not a state is refused and the caller
        // starts from the defaults.
        let wild = shape.replace("52.0", "500.0");
        assert_eq!(Params::from_json(&wild).unwrap().trust, 100.0);
        for bad in ["", "not json", "{}", r#"{"version":2,"trust":1}"#] {
            assert!(Params::from_json(bad).is_err(), "{bad}");
        }
        let fresh = Params::from_json("garbage").unwrap_or_default();
        assert_eq!(shown(&fresh), (50.0, 50.0, 60.0));
        assert_eq!(fresh.fatigue, 0.0);
    }

    #[test]
    fn deltas_fall_back_to_the_built_in_values_when_character_toml_is_partial() {
        let m = super::super::manifest::Manifest::from_toml(
            "[deltas.profit_exit]\nr_cap = 2.0\n[deltas.player_followed_and_won]\ntrust = 6.0\n[drift]\ncalm_to = 70.0\n[day_start]\ncalm_bonus = 5.0\n[deltas.gap_or_breakout]\nrecover_minutes = 10\n",
        )
        .unwrap();
        let built_in = Deltas::default();
        assert_eq!(m.deltas.profit_exit.r_cap, 2.0);
        assert_eq!(m.deltas.profit_exit.confidence_per_r, 3.0);
        assert_eq!(m.deltas.player_followed_and_won, Effect::new(6.0, 1.0, 0.0));
        assert_eq!(m.deltas.player_took_advice, built_in.player_took_advice);
        assert_eq!(m.deltas.drift.calm_to, 70.0);
        assert_eq!(m.deltas.drift.calm_rate, 0.01);
        assert_eq!(m.deltas.day_start.calm_bonus, 5.0);
        assert_eq!(m.deltas.gap_or_breakout.recover_minutes, 10);
        assert_eq!(m.deltas.gap_or_breakout.calm, -3.0);
        assert_eq!(m.deltas.stop_out, built_in.stop_out);
        // A table the program does not know is passed over.
        let m = super::super::manifest::Manifest::from_toml(
            "[deltas.stop_saved_a_drop]\ntrust = 3.0\nconfidence = 2.0\n[deltas.watch_paid_off]\nconfidence = 4.0\n",
        )
        .unwrap();
        assert_eq!(m.deltas.watch_paid_off, Effect::new(0.0, 4.0, 0.0));
        assert_eq!(m.deltas.position_sold_by_other, built_in.position_sold_by_other);
    }
}
