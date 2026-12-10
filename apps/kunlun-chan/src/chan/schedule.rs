//! The character's day: when a decision round starts. Fixed times (the call auction at 09:20, the
//! open check at 09:35, the pre-close at 14:50, the review at 15:05), a round every half hour inside
//! the sessions and a round for events, under the gates: a trading day, not paused, the AI ready,
//! one round at a time and a cap per day. Pure: the time is an argument.

use std::collections::BTreeSet;
use std::time::Duration;

use super::clock::{in_session, phase_of, slot_time_us, Phase};
use super::triggers::Trigger;

/// Rounds a day at most, the closing rounds included.
pub const DAY_CAP: u32 = 60;
/// Rounds kept for the pre-close and the review.
pub const RESERVE: u32 = 5;
/// The least time between two rounds for events, in microseconds.
pub const EVENT_GAP_US: u64 = 60_000_000;
/// The time after a round that a routine round follows, in microseconds.
pub const ROUTINE_GAP_US: u64 = 30 * 60 * 1_000_000;
/// How long after the AI is ready a routine round catches up a day that started late, in
/// microseconds.
pub const CATCH_UP_US: u64 = 10_000_000;
/// Sub-rounds a pre-open or a review round may chain.
pub const CHAIN_MAX: u8 = 5;

/// What a round is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TurnKind {
    /// 09:20, before the open
    PreOpen,
    /// 09:35, after the open
    OpenCheck,
    /// Something happened
    Event,
    /// Every half hour inside the sessions
    Routine,
    /// 14:50
    PreClose,
    /// 15:05, after the close
    Review,
}

impl TurnKind {
    /// The scene the prompt names.
    pub fn scene(self) -> &'static str {
        match self {
            TurnKind::PreOpen => "盘前",
            TurnKind::Review => "盘后复盘",
            _ => "决策",
        }
    }

    /// What the log calls it.
    pub fn name(self) -> &'static str {
        match self {
            TurnKind::PreOpen => "pre_open",
            TurnKind::OpenCheck => "open_check",
            TurnKind::Event => "event",
            TurnKind::Routine => "routine",
            TurnKind::PreClose => "pre_close",
            TurnKind::Review => "review",
        }
    }

    /// The time of a fixed round as hour and minute.
    fn slot(self) -> Option<(u8, u8)> {
        match self {
            TurnKind::PreOpen => Some((9, 20)),
            TurnKind::OpenCheck => Some((9, 35)),
            TurnKind::PreClose => Some((14, 50)),
            TurnKind::Review => Some((15, 5)),
            TurnKind::Event | TurnKind::Routine => None,
        }
    }

    /// How long after its time a fixed round is still worth starting, in minutes; `None` for one
    /// that is made up whenever it is late.
    fn window_min(self) -> Option<u32> {
        match self {
            TurnKind::PreOpen => Some(10),
            TurnKind::OpenCheck => Some(30),
            TurnKind::PreClose => Some(10),
            TurnKind::Review | TurnKind::Event | TurnKind::Routine => None,
        }
    }

    /// Whether the round is kept for the closing of the day.
    fn closing(self) -> bool {
        matches!(self, TurnKind::PreClose | TurnKind::Review)
    }

    /// How many sub-rounds the round may chain.
    pub fn chain_max(self) -> u8 {
        match self {
            TurnKind::PreOpen | TurnKind::Review => CHAIN_MAX,
            _ => 1,
        }
    }
}

/// The fixed rounds in the order of their times.
const FIXED: [TurnKind; 4] = [
    TurnKind::PreOpen,
    TurnKind::OpenCheck,
    TurnKind::PreClose,
    TurnKind::Review,
];

/// What lets a round start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gates {
    /// The day is a trading day
    pub trading_day: bool,
    /// The player paused her
    pub paused: bool,
    /// The AI is connected
    pub ai_ready: bool,
    /// Rounds a day at most
    pub cap: u32,
    /// Rounds kept for the closing rounds
    pub reserve: u32,
}

impl Default for Gates {
    fn default() -> Self {
        Gates {
            trading_day: true,
            paused: false,
            ai_ready: true,
            cap: DAY_CAP,
            reserve: RESERVE,
        }
    }
}

impl Gates {
    /// The gates of a day capped at `cap` rounds: the closing rounds keep `RESERVE` of them, or a
    /// third of a smaller cap.
    pub fn of(cap: u32, trading_day: bool, paused: bool, ai_ready: bool) -> Gates {
        Gates {
            trading_day,
            paused,
            ai_ready,
            cap,
            reserve: RESERVE.min(cap / 3),
        }
    }
}

/// A round to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    /// What it is
    pub kind: TurnKind,
    /// What asked for it, without repeats
    pub reasons: Vec<Trigger>,
    /// Sub-rounds it may chain
    pub chain_max: u8,
}

/// The day's rounds.
#[derive(Debug, Clone, Default)]
pub struct Scheduler {
    day: u32,
    turns_today: u32,
    fired: BTreeSet<TurnKind>,
    last_turn_end_us: Option<u64>,
    pending: Vec<Trigger>,
    busy: bool,
    last_event_turn_us: Option<u64>,
    ready_since_us: Option<u64>,
}

/// Where a fixed round stands at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SlotState {
    NotYet,
    Open,
    Missed,
}

impl Scheduler {
    /// Starts the day `day` (`YYYYMMDD`) when it is not the one that runs.
    pub fn on_day(&mut self, day: u32) {
        if self.day == day {
            return;
        }
        self.day = day;
        self.turns_today = 0;
        self.fired.clear();
        self.last_turn_end_us = None;
        self.pending.clear();
        self.last_event_turn_us = None;
    }

    /// Rounds started today.
    pub fn turns_today(&self) -> u32 {
        self.turns_today
    }

    /// Whether a round runs.
    pub fn busy(&self) -> bool {
        self.busy
    }

    /// Asks for a round. What is already asked for waits once, not twice.
    pub fn push(&mut self, t: Trigger) {
        if !self.pending.contains(&t) {
            self.pending.push(t);
        }
    }

    /// What waits for a round.
    pub fn pending(&self) -> &[Trigger] {
        &self.pending
    }

    fn state_of(&self, kind: TurnKind, now_us: u64) -> SlotState {
        let Some(at) = kind.slot().and_then(|hm| slot_time_us(self.day, hm)) else {
            return SlotState::NotYet;
        };
        if self.fired.contains(&kind) {
            return SlotState::Missed;
        }
        if now_us < at {
            return SlotState::NotYet;
        }
        match kind.window_min() {
            Some(w) if now_us > at + u64::from(w) * 60_000_000 => SlotState::Missed,
            _ => SlotState::Open,
        }
    }

    /// The round to start at `now_us`, if one is due: the fixed rounds first, then events, then the
    /// routine round. What waits for a round is handed to it. The caller starts it with
    /// [`Scheduler::started`].
    pub fn due(&mut self, now_us: u64, g: &Gates) -> Option<Turn> {
        if !g.ai_ready {
            self.ready_since_us = None;
        } else if self.ready_since_us.is_none() {
            self.ready_since_us = Some(now_us);
        }
        if self.busy || !g.trading_day || g.paused || !g.ai_ready || self.turns_today >= g.cap {
            return None;
        }
        let closing_only = self.turns_today >= g.cap.saturating_sub(g.reserve);
        let kind = FIXED
            .into_iter()
            .find(|k| self.state_of(*k, now_us) == SlotState::Open)
            .filter(|k| !closing_only || k.closing())
            .or_else(|| {
                if closing_only {
                    return None;
                }
                let event_ready = self.last_event_turn_us.is_none_or(|t| now_us >= t + EVENT_GAP_US);
                if in_session(now_us) && !self.pending.is_empty() && event_ready {
                    return Some(TurnKind::Event);
                }
                self.routine_due(now_us).then_some(TurnKind::Routine)
            })?;
        Some(Turn {
            kind,
            reasons: std::mem::take(&mut self.pending),
            chain_max: kind.chain_max(),
        })
    }

    /// Whether a routine round is due: inside a session, half an hour after the last round, or, for
    /// a day that started late, a few seconds after the AI is ready.
    fn routine_due(&self, now_us: u64) -> bool {
        if !in_session(now_us) {
            return false;
        }
        match self.last_turn_end_us {
            Some(end) => now_us >= end + ROUTINE_GAP_US,
            None => self.ready_since_us.is_some_and(|t| now_us >= t + CATCH_UP_US),
        }
    }

    /// Notes that a round of `kind` started at `now_us`.
    pub fn started(&mut self, kind: TurnKind, now_us: u64) {
        self.busy = true;
        self.turns_today += 1;
        match kind {
            TurnKind::Event => self.last_event_turn_us = Some(now_us),
            k if k.slot().is_some() => {
                self.fired.insert(k);
            }
            _ => {}
        }
        // A fixed round that was passed over for a later one is not made up.
        for k in FIXED {
            if self.state_of(k, now_us) == SlotState::Missed {
                self.fired.insert(k);
            }
        }
    }

    /// Notes that the round that ran ended at `now_us`.
    pub fn finished(&mut self, now_us: u64) {
        self.busy = false;
        self.last_turn_end_us = Some(now_us);
    }

    /// When the round that ran last today ended.
    pub fn last_round_end(&self) -> Option<u64> {
        self.last_turn_end_us
    }

    /// The next round the schedule foresees from `now_us`, with its time (`now_us` for one that is
    /// due): a fixed round not started yet and still in its window, or the routine round half an
    /// hour after the last one inside a session (one that would fall in the lunch break waits for
    /// the afternoon; none is held after the close). Rounds that events ask for are not foreseen,
    /// and the pause and the AI are not looked at. `None` on a day that is not a trading day, when
    /// the day's rounds are used up, or when no round is left today.
    pub fn next_round(&self, now_us: u64, g: &Gates) -> Option<(u64, TurnKind)> {
        if !g.trading_day || self.turns_today >= g.cap {
            return None;
        }
        let closing_only = self.turns_today >= g.cap.saturating_sub(g.reserve);
        let mut best: Option<(u64, TurnKind)> = None;
        let mut take = |at: u64, kind: TurnKind| {
            if best.is_none_or(|(b, _)| at < b) {
                best = Some((at, kind));
            }
        };
        for k in FIXED {
            if closing_only && !k.closing() {
                continue;
            }
            match self.state_of(k, now_us) {
                SlotState::NotYet => {
                    if let Some(at) = k.slot().and_then(|hm| slot_time_us(self.day, hm)) {
                        take(at, k);
                    }
                }
                SlotState::Open => take(now_us, k),
                SlotState::Missed => {}
            }
        }
        if !closing_only {
            if let Some(at) = self.routine_at(now_us) {
                take(at, TurnKind::Routine);
            }
        }
        best
    }

    /// When the routine round can start from `now_us`: half an hour after the last round, or at
    /// once for a day without one, moved into the next session of the day.
    fn routine_at(&self, now_us: u64) -> Option<u64> {
        let earliest = self
            .last_turn_end_us
            .map_or(now_us, |end| (end + ROUTINE_GAP_US).max(now_us));
        match phase_of(earliest) {
            Phase::Morning | Phase::Afternoon => Some(earliest),
            Phase::Lunch => slot_time_us(self.day, (13, 0)),
            Phase::Before0915 | Phase::PreOpen => slot_time_us(self.day, (9, 30)),
            Phase::After => None,
        }
    }

    /// How long until something can be due without an event, for the repaint timer.
    pub fn next_wake(&self, now_us: u64) -> Option<Duration> {
        if self.busy {
            return None;
        }
        let mut next: Option<u64> = None;
        let mut take = |t: u64| {
            if t > now_us {
                next = Some(next.map_or(t, |n| n.min(t)));
            }
        };
        for k in FIXED {
            if let Some(at) = k.slot().and_then(|hm| slot_time_us(self.day, hm)) {
                if !self.fired.contains(&k) {
                    take(at);
                }
            }
        }
        if let Some(end) = self.last_turn_end_us {
            take(end + ROUTINE_GAP_US);
        }
        if !self.pending.is_empty() {
            if let Some(t) = self.last_event_turn_us {
                take(t + EVENT_GAP_US);
            }
        }
        next.map(|t| Duration::from_micros(t - now_us))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u32 = 20_261_209;

    fn at(h: u8, m: u8) -> u64 {
        slot_time_us(DAY, (h, m)).unwrap()
    }

    fn sig(symbol: &str) -> Trigger {
        Trigger::Gap {
            symbol: symbol.to_string(),
        }
    }

    fn scheduler() -> Scheduler {
        let mut s = Scheduler::default();
        s.on_day(DAY);
        s
    }

    /// Starts and finishes the round that is due at `now`, as the app does; the kind of it.
    fn run(s: &mut Scheduler, now: u64, g: &Gates) -> Option<TurnKind> {
        let turn = s.due(now, g)?;
        s.started(turn.kind, now);
        s.finished(now + 20_000_000);
        Some(turn.kind)
    }

    #[test]
    fn the_next_round_foreseen_is_the_one_that_starts() {
        let (mut s, g) = (scheduler(), Gates::default());
        use TurnKind::*;
        assert_eq!(s.next_round(at(8, 0), &g), Some((at(9, 20), PreOpen)));
        let mut foreseen = s.next_round(at(9, 0), &g);
        // One look a minute; each round starts at the first look at or after the time foreseen.
        for minute in 9 * 60..=15 * 60 + 30 {
            let now = at((minute / 60) as u8, (minute % 60) as u8);
            if let Some(kind) = run(&mut s, now, &g) {
                let (when, what) = foreseen.expect("a round was foreseen");
                assert_eq!(what, kind, "at {minute}");
                assert!(when <= now && now < when + 60_000_000, "{kind:?} at {minute}");
                foreseen = s.next_round(now + 20_000_000, &g);
            }
        }
        assert_eq!(foreseen, None, "nothing after the review");
        assert_eq!(s.last_round_end(), Some(at(15, 5) + 20_000_000));
    }

    #[test]
    fn the_next_round_waits_out_the_lunch_break_and_respects_the_gates() {
        use TurnKind::*;
        let g = Gates::default();
        // A round that ended at 11:10 is followed in the afternoon, not in the break.
        let mut s = scheduler();
        s.started(Routine, at(11, 9));
        s.finished(at(11, 10));
        assert_eq!(s.next_round(at(11, 20), &g), Some((at(13, 0), Routine)));
        // A routine round would come after the close: the pre-close round is next.
        let mut s = scheduler();
        s.started(Routine, at(14, 39));
        s.finished(at(14, 40));
        assert_eq!(s.next_round(at(14, 41), &g), Some((at(14, 50), PreClose)));
        // A fixed round in its window is due now.
        let s = scheduler();
        assert_eq!(s.next_round(at(9, 22), &g), Some((at(9, 22), PreOpen)));
        // No trading day, the cap reached: nothing; the reserve keeps only the closing rounds.
        let off = Gates {
            trading_day: false,
            ..g
        };
        assert_eq!(s.next_round(at(10, 0), &off), None);
        let mut s = scheduler();
        for k in 0..3 {
            s.started(Event, at(10, k));
            s.finished(at(10, k) + 1);
        }
        assert_eq!(s.next_round(at(10, 5), &Gates::of(3, true, false, true)), None);
        assert_eq!(
            s.next_round(at(10, 5), &Gates::of(4, true, false, true)),
            Some((at(14, 50), PreClose))
        );
        assert_eq!(Gates::of(60, true, false, true).reserve, RESERVE);
        assert_eq!(Gates::of(3, true, true, false).reserve, 1);
    }

    #[test]
    fn scheduler_golden_a_full_trading_day() {
        let (mut s, g) = (scheduler(), Gates::default());
        let mut day = Vec::new();
        // One look a minute from 09:00 to 15:30.
        for minute in 9 * 60..=15 * 60 + 30 {
            let now = at((minute / 60) as u8, (minute % 60) as u8);
            if let Some(kind) = run(&mut s, now, &g) {
                day.push((minute / 60, minute % 60, kind));
            }
        }
        use TurnKind::*;
        let want = [
            (9, 20, PreOpen),
            (9, 35, OpenCheck),
            // Half an hour after the open check ended (09:35:20), the first look after it.
            (10, 6, Routine),
            (10, 37, Routine),
            (11, 8, Routine),
            // The break takes none; the afternoon's first look is more than half an hour on.
            (13, 0, Routine),
            (13, 31, Routine),
            (14, 2, Routine),
            (14, 33, Routine),
            (14, 50, PreClose),
            (15, 5, Review),
        ];
        assert_eq!(day, want.to_vec());
        assert_eq!(s.turns_today(), 11);
        // After the review nothing else is due, whatever the time.
        assert_eq!(run(&mut s, at(16, 0), &g), None);
        assert_eq!(run(&mut s, at(21, 0), &g), None);
    }

    #[test]
    fn scheduler_merges_events_while_busy_and_waits_sixty_seconds_between_event_turns() {
        let (mut s, g) = (scheduler(), Gates::default());
        // The morning rounds are over; the day runs.
        s.started(TurnKind::PreOpen, at(9, 20));
        s.finished(at(9, 21));
        s.started(TurnKind::OpenCheck, at(9, 35));
        s.finished(at(9, 36));
        let t = at(10, 0);
        s.push(sig("600519"));
        s.push(sig("600519"));
        s.push(sig("000001"));
        assert_eq!(s.pending().len(), 2, "the same cause is kept once");
        let turn = s.due(t, &g).unwrap();
        assert_eq!(turn.kind, TurnKind::Event);
        assert_eq!(turn.reasons, vec![sig("600519"), sig("000001")]);
        assert_eq!(turn.chain_max, 1);
        s.started(TurnKind::Event, t);
        // While the round runs events wait and no round starts.
        s.push(sig("300750"));
        s.push(sig("300750"));
        assert!(s.busy());
        assert_eq!(s.due(t + 5_000_000, &g), None);
        s.finished(t + 20_000_000);
        // Sixty seconds after the last event round, not before.
        assert_eq!(s.due(t + 59_000_000, &g), None);
        let turn = s.due(t + 60_000_000, &g).unwrap();
        assert_eq!((turn.kind, turn.reasons), (TurnKind::Event, vec![sig("300750")]));
        // The event round counts as a round for the half hour of the routine.
        s.started(TurnKind::Event, t + 60_000_000);
        s.finished(t + 70_000_000);
        assert_eq!(s.due(t + 70_000_000 + ROUTINE_GAP_US - 1, &g), None);
        assert_eq!(
            s.due(t + 70_000_000 + ROUTINE_GAP_US, &g).map(|t| t.kind),
            Some(TurnKind::Routine)
        );
        // The wake-up is the next time something is due.
        let mut idle = scheduler();
        idle.started(TurnKind::PreOpen, at(9, 20));
        idle.finished(at(9, 21));
        assert_eq!(idle.next_wake(at(9, 22)), Some(Duration::from_secs(13 * 60)));
        idle.push(sig("600519"));
        assert!(idle.next_wake(at(9, 22)).is_some());
        idle.started(TurnKind::Routine, at(9, 30));
        assert_eq!(idle.next_wake(at(9, 31)), None, "nothing is planned while a round runs");
    }

    #[test]
    fn scheduler_caps_at_sixty_and_keeps_five_for_the_closing_turns() {
        let g = Gates {
            cap: 6,
            reserve: 2,
            ..Gates::default()
        };
        let mut s = scheduler();
        // Four rounds in the day's middle, an event each time.
        let mut now = at(10, 10);
        for n in 0..4 {
            s.push(sig(&format!("60000{n}")));
            assert_eq!(run(&mut s, now, &g), Some(TurnKind::Event), "round {n}");
            now += 61_000_000;
        }
        assert_eq!(s.turns_today(), 4);
        // From here on only the closing rounds are allowed: events and routines stop.
        s.push(sig("600519"));
        assert_eq!(run(&mut s, now, &g), None);
        assert_eq!(run(&mut s, now + ROUTINE_GAP_US, &g), None);
        assert_eq!(run(&mut s, at(14, 50), &g), Some(TurnKind::PreClose));
        assert_eq!(run(&mut s, at(15, 5), &g), Some(TurnKind::Review));
        // At the cap nothing starts.
        assert_eq!(s.turns_today(), 6);
        let mut capped = scheduler();
        capped.started(TurnKind::PreOpen, at(9, 20));
        for _ in 0..5 {
            capped.started(TurnKind::Routine, at(10, 0));
        }
        capped.finished(at(10, 1));
        assert_eq!(capped.due(at(15, 5), &g), None);
        // The default is sixty, with five kept.
        let d = Gates::default();
        assert_eq!((d.cap, d.reserve), (60, 5));
    }

    #[test]
    fn scheduler_never_opens_a_turn_when_paused_or_on_a_non_trading_day() {
        let mut s = scheduler();
        let now = at(9, 20);
        for (name, gates) in [
            (
                "paused",
                Gates {
                    paused: true,
                    ..Gates::default()
                },
            ),
            (
                "not a trading day",
                Gates {
                    trading_day: false,
                    ..Gates::default()
                },
            ),
            (
                "AI not ready",
                Gates {
                    ai_ready: false,
                    ..Gates::default()
                },
            ),
        ] {
            assert_eq!(s.due(now, &gates), None, "{name}");
            assert_eq!(s.due(at(15, 5), &gates), None, "{name}, review");
        }
        // The pre-open round is still there when the gates open within its window.
        assert_eq!(
            s.due(at(9, 25), &Gates::default()).map(|t| t.kind),
            Some(TurnKind::PreOpen)
        );
    }

    #[test]
    fn scheduler_catches_up_a_missed_review_and_runs_a_routine_when_started_mid_session() {
        let g = Gates::default();
        // Started at 10:20: the pre-open and the open check are gone, not made up; ten seconds after
        // the AI is ready a routine round runs.
        let mut s = scheduler();
        let t = at(10, 20);
        assert_eq!(s.due(t, &g), None, "the AI just became ready");
        assert_eq!(s.due(t + 9_000_000, &g), None);
        assert_eq!(s.due(t + 10_000_000, &g).map(|t| t.kind), Some(TurnKind::Routine));
        s.started(TurnKind::Routine, t + 10_000_000);
        s.finished(t + 30_000_000);
        // The past fixed rounds stay missed.
        assert_eq!(s.due(t + 60_000_000, &g), None);
        // Opened after 15:05 with no review done today: one is run, once.
        let mut late = scheduler();
        assert_eq!(late.due(at(16, 30), &g).map(|t| t.kind), Some(TurnKind::Review));
        late.started(TurnKind::Review, at(16, 30));
        late.finished(at(16, 40));
        assert_eq!(late.due(at(16, 45), &g), None);
        // A pre-close that was missed is not made up, the review still is.
        let mut after = scheduler();
        assert_eq!(after.due(at(15, 10), &g).map(|t| t.kind), Some(TurnKind::Review));
        // A new day starts the count again.
        late.on_day(20_261_210);
        assert_eq!(late.turns_today(), 0);
        assert!(late.due(slot_time_us(20_261_210, (9, 20)).unwrap(), &g).is_some());
    }
}
