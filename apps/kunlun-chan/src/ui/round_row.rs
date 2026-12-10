//! The round row of the left column: the time left until the next decision round, as a bar that
//! empties from the end of the last round to the start of the next one, with the time left in it.
//!
//! What the row says is worked out by [`RoundRow::of`], a pure function of the schedule, the gates
//! and the clock; [`show`] only draws it.

use std::time::Duration;

use egui::Ui;

use crate::chan::clock::hhmm;
use crate::chan::schedule::{Gates, Scheduler, TurnKind, ROUTINE_GAP_US};
use crate::i18n::ZH;
use crate::ui::colors;

/// Height of a row of the left column's bars.
pub const ROW_HEIGHT: f32 = 18.0;
/// Width of the label in front of a bar.
const LABEL_WIDTH: f32 = 44.0;

/// What the round row shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RoundRow {
    /// Not logged in, or the day is not known yet
    Unknown,
    /// Not a trading day
    Closed,
    /// No round is left today, or the day's rounds are used up
    Done,
    /// The AI is not connected
    NoAi,
    /// The player paused her
    Paused,
    /// A round runs
    Running,
    /// The next round is foreseen
    Waiting {
        /// When it starts
        at_us: u64,
        /// What it is
        kind: TurnKind,
        /// Time left until it starts
        left_us: u64,
        /// The share of the wait that is left, 1 at the end of the last round, 0 at the start
        share: f32,
    },
}

impl RoundRow {
    /// The row at `now_us`; `running` when a round waits for her answer.
    pub fn of(sched: Option<&Scheduler>, g: &Gates, running: bool, now_us: u64) -> RoundRow {
        let Some(sched) = sched else {
            return RoundRow::Unknown;
        };
        if running {
            return RoundRow::Running;
        }
        if !g.trading_day {
            return RoundRow::Closed;
        }
        if g.paused {
            return RoundRow::Paused;
        }
        if !g.ai_ready {
            return RoundRow::NoAi;
        }
        let Some((at_us, kind)) = sched.next_round(now_us, g) else {
            return RoundRow::Done;
        };
        let since = sched
            .last_round_end()
            .filter(|end| *end <= now_us)
            .unwrap_or_else(|| at_us.saturating_sub(ROUTINE_GAP_US))
            .min(now_us);
        let left_us = at_us.saturating_sub(now_us);
        let total = at_us.saturating_sub(since);
        let share = if total == 0 {
            0.0
        } else {
            (left_us as f64 / total as f64) as f32
        };
        RoundRow::Waiting {
            at_us,
            kind,
            left_us,
            share,
        }
    }

    /// The share of the bar that is filled.
    pub fn share(&self) -> f32 {
        match self {
            RoundRow::Waiting { share, .. } => share.clamp(0.0, 1.0),
            RoundRow::Running => 1.0,
            _ => 0.0,
        }
    }

    /// The text in the bar.
    pub fn text(&self) -> String {
        match self {
            RoundRow::Unknown => "—".to_string(),
            RoundRow::Closed => ZH.round_closed.to_string(),
            RoundRow::Done => ZH.round_done.to_string(),
            RoundRow::NoAi => ZH.round_no_ai.to_string(),
            RoundRow::Paused => ZH.round_paused.to_string(),
            RoundRow::Running => ZH.round_running.to_string(),
            RoundRow::Waiting { left_us: 0, .. } => ZH.round_soon.to_string(),
            RoundRow::Waiting { left_us, .. } => format!("{} {}", ZH.round_left, clock_text(*left_us)),
        }
    }

    /// The hover text: the next round and the day's count.
    pub fn hover(&self, today: u32, cap: u32) -> String {
        let count = format!("{} {today}/{cap}", ZH.round_today);
        match self {
            RoundRow::Waiting { at_us, kind, .. } => {
                format!("{} {}（{}）\n{count}", ZH.round_next, hhmm(*at_us), kind_word(*kind))
            }
            _ => count,
        }
    }

    /// How long until the text changes, when it counts down.
    pub fn repaint_in(&self) -> Option<Duration> {
        match self {
            RoundRow::Waiting { left_us, .. } if *left_us > 0 => {
                Some(Duration::from_micros(left_us % 1_000_000).max(Duration::from_millis(50)))
            }
            _ => None,
        }
    }
}

/// `left_us` as `m:ss`, or `h:mm:ss` from an hour on; a part of a second counts as a whole one.
pub fn clock_text(left_us: u64) -> String {
    let s = left_us.div_ceil(1_000_000);
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// What the player calls a round of `kind`.
fn kind_word(kind: TurnKind) -> &'static str {
    match kind {
        TurnKind::PreOpen => ZH.round_kind_pre_open,
        TurnKind::OpenCheck => ZH.round_kind_open_check,
        TurnKind::Event => ZH.round_kind_event,
        TurnKind::Routine => ZH.round_kind_routine,
        TurnKind::PreClose => ZH.round_kind_pre_close,
        TurnKind::Review => ZH.round_kind_review,
    }
}

/// Draws the row: the label, the bar with its text, the hover text; asks for the next frame
/// while it counts down.
pub fn show(ui: &mut Ui, row: &RoundRow, today: u32, cap: u32) {
    ui.horizontal(|ui| {
        ui.add_sized([LABEL_WIDTH, ROW_HEIGHT], egui::Label::new(ZH.turns_label));
        let fill = match row {
            RoundRow::Running => colors::CHAN.gamma_multiply(0.6),
            _ => colors::CHAN,
        };
        ui.add(
            egui::ProgressBar::new(row.share())
                .text(row.text())
                .fill(fill)
                .desired_width(ui.available_width()),
        )
        .on_hover_text(row.hover(today, cap));
    });
    if let Some(wait) = row.repaint_in() {
        ui.ctx().request_repaint_after(wait);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chan::clock::slot_time_us;

    const DAY: u32 = 20_261_209;

    fn at(h: u8, m: u8) -> u64 {
        slot_time_us(DAY, (h, m)).unwrap()
    }

    fn day() -> Scheduler {
        let mut s = Scheduler::default();
        s.on_day(DAY);
        s
    }

    #[test]
    fn the_bar_empties_from_the_last_round_to_the_next() {
        let g = Gates::default();
        let mut s = day();
        s.started(TurnKind::Routine, at(10, 30));
        s.finished(at(10, 35));
        // The next routine round is half an hour after 10:35; at 10:50 half of the wait is left.
        let row = RoundRow::of(Some(&s), &g, false, at(10, 50));
        assert_eq!(
            row,
            RoundRow::Waiting {
                at_us: at(11, 5),
                kind: TurnKind::Routine,
                left_us: 15 * 60_000_000,
                share: 0.5,
            }
        );
        assert_eq!(row.text(), "剩 15:00");
        assert_eq!(
            row.hover(12, 60),
            "下一回合 11:05（例行）
今日 12/60"
        );
        // Right after the round it is full, at its time it is empty and says so.
        assert!((RoundRow::of(Some(&s), &g, false, at(10, 35)).share() - 1.0).abs() < 1e-6);
        let due = RoundRow::of(Some(&s), &g, false, at(11, 5));
        assert_eq!(due.share(), 0.0);
        assert_eq!(due.text(), "即将开始");
        assert_eq!(due.repaint_in(), None);
    }

    #[test]
    fn before_the_first_round_the_bar_counts_down_its_last_half_hour() {
        let g = Gates::default();
        let s = day();
        // Long before 09:20 the bar is full; in the last half hour it empties.
        let early = RoundRow::of(Some(&s), &g, false, at(7, 0));
        assert_eq!(early.share(), 1.0);
        assert_eq!(early.text(), "剩 2:20:00");
        let row = RoundRow::of(Some(&s), &g, false, at(9, 5));
        assert!((row.share() - 0.5).abs() < 1e-6, "{row:?}");
        assert_eq!(row.hover(0, 60), "下一回合 09:20（盘前）\n今日 0/60");
    }

    #[test]
    fn the_row_tells_why_no_round_comes() {
        let g = Gates::default();
        let mut s = day();
        let now = at(10, 0);
        assert_eq!(RoundRow::of(None, &g, false, now), RoundRow::Unknown);
        assert_eq!(RoundRow::of(Some(&s), &g, true, now), RoundRow::Running);
        assert_eq!(RoundRow::of(Some(&s), &g, true, now).share(), 1.0);
        let closed = Gates {
            trading_day: false,
            ..g
        };
        assert_eq!(RoundRow::of(Some(&s), &closed, false, now), RoundRow::Closed);
        let paused = Gates { paused: true, ..g };
        assert_eq!(RoundRow::of(Some(&s), &paused, false, now), RoundRow::Paused);
        let no_ai = Gates { ai_ready: false, ..g };
        assert_eq!(RoundRow::of(Some(&s), &no_ai, false, now), RoundRow::NoAi);
        // A review that never ran is still due late in the day; once it ran, nothing is left.
        assert!(matches!(
            RoundRow::of(Some(&s), &g, false, at(15, 30)),
            RoundRow::Waiting {
                kind: TurnKind::Review,
                left_us: 0,
                ..
            }
        ));
        s.started(TurnKind::Review, at(15, 31));
        s.finished(at(15, 32));
        assert_eq!(RoundRow::of(Some(&s), &g, false, at(15, 40)), RoundRow::Done);
        for (row, text) in [
            (RoundRow::Unknown, "—"),
            (RoundRow::Closed, "今日休市"),
            (RoundRow::Done, "今日已结束"),
            (RoundRow::NoAi, "未连接 AI"),
            (RoundRow::Paused, "已暂停"),
            (RoundRow::Running, "进行中"),
        ] {
            assert_eq!(row.text(), text);
            assert_eq!(row.repaint_in(), None);
        }
    }

    #[test]
    fn the_time_left_reads_as_a_clock_and_wakes_on_the_second() {
        assert_eq!(clock_text(0), "0:00");
        assert_eq!(clock_text(1), "0:01", "a part of a second counts");
        assert_eq!(clock_text(59_000_000), "0:59");
        assert_eq!(clock_text(15 * 60_000_000 + 1), "15:01");
        assert_eq!(clock_text(3_600_000_000), "1:00:00");
        let row = RoundRow::Waiting {
            at_us: 0,
            kind: TurnKind::Routine,
            left_us: 61_250_000,
            share: 0.1,
        };
        assert_eq!(row.repaint_in(), Some(Duration::from_millis(250)));
    }
}
