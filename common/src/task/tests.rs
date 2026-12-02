//! The task rules (goals, daily judgement, assignment states, revisions) on fixed figures, the
//! JSON of the trading view and the body kind 10 answer.

use std::collections::BTreeMap;

use serde_json::json;

use super::eval::{check_overlap, AccountEdits};
use super::wire::{
    EVAL_LEN, GOALS_LEN, HEADER_LEN, ITEM_HEADER, ITEM_PREFIX_LEN, ITEM_PREV, ITEM_TASK, PREV_LEN, TASK_FIXED_LEN,
};
use super::*;
use crate::manager::ManagerErrorCode;
use crate::position::wire::{split_answer, AnswerItem, ANSWER_ITEMS_MAX};
use crate::position::AMOUNT_SCALE;
use crate::wire::client::{
    decode_frame, Downstream, MsgType, NotificationKind, QueryBody, QueryResponse, MAX_FRAME_LEN,
};
use crate::wire::codec::{Reader, WireError};

fn day(s: &str) -> TaskDay {
    s.parse().unwrap()
}

fn acct(s: &str) -> FullAccount {
    s.parse().unwrap()
}

fn px(s: &str) -> Price {
    s.parse().unwrap()
}

fn amt(s: &str) -> Amount {
    s.parse().unwrap()
}

fn qty_goal(cmp: GoalCmp, v: i64) -> TaskGoals {
    TaskGoals {
        qty: Some(Goal::new(cmp, v)),
        ..TaskGoals::default()
    }
}

fn cost_goal(cmp: GoalCmp, v: &str) -> TaskGoals {
    TaskGoals {
        avg_cost: Some(Goal::new(cmp, px(v))),
        ..TaskGoals::default()
    }
}

fn value_goal(cmp: GoalCmp, v: &str) -> TaskGoals {
    TaskGoals {
        value: Some(Goal::new(cmp, amt(v))),
        ..TaskGoals::default()
    }
}

/// Goals of a building task: at least 200 lots, a value of at least 30,000,000.00, an
/// average cost of at most 1,650.00.
fn example_goals() -> TaskGoals {
    TaskGoals {
        qty: Some(Goal::new(GoalCmp::Gte, 20_000)),
        value: Some(Goal::new(GoalCmp::Gte, amt("30000000.00"))),
        avg_cost: Some(Goal::new(GoalCmp::Lte, px("1650.00"))),
    }
}

fn content() -> TaskContent {
    TaskContent {
        market: Market::CnA,
        symbol: "600519".into(),
        symbol_name: Some("贵州茅台".into()),
        ccy: Ccy::CNY,
        goals: example_goals(),
        deadline: day("2026-11-15"),
        note: Some("分三天建仓，避开午盘".into()),
    }
}

/// A-share opening figures: the cost scale of 600519 is 2 + 4 = 6.
fn open(q_open: i64, prev_close: Option<&str>, carry_qty: i64, carry_cost: &str) -> Holding {
    DayOpen {
        q_open,
        prev_close: prev_close.map(px),
        carry_qty,
        carry_cost: amt(carry_cost),
    }
    .holding(cost_scale(Market::CnA, "600519"))
}

fn live(qty: i64) -> Holding {
    Holding {
        qty,
        value: None,
        avg_cost: None,
    }
}

// ========== Goals ==========

#[test]
fn quantity_goals() {
    // ≥ 20000 at 20000.
    let c = Goal::new(GoalCmp::Gte, 20_000_i64).check(Some(&20_000));
    assert_eq!((c.diff, c.met), (Some(0), true));
    // ≥ 20000 at 19999.
    let c = Goal::new(GoalCmp::Gte, 20_000_i64).check(Some(&19_999));
    assert_eq!((c.diff, c.met), (Some(1), false));
    // ≤ 10000 at 10000.
    let c = Goal::new(GoalCmp::Lte, 10_000_i64).check(Some(&10_000));
    assert_eq!((c.diff, c.met), (Some(0), true));
    // ≤ 0 at −100 (an FX short): the difference is +100 and the goal is met.
    let c = Goal::new(GoalCmp::Lte, 0_i64).check(Some(&-100));
    assert_eq!((c.diff, c.met), (Some(100), true));
    // Building 200 lots from 12,000 shares lacks +8,000; reducing to 100
    // lots from 10,100 exceeds by −100.
    assert_eq!(
        Goal::new(GoalCmp::Gte, 20_000_i64).check(Some(&12_000)),
        GoalCheck {
            diff: Some(8_000),
            met: false
        }
    );
    assert_eq!(
        Goal::new(GoalCmp::Lte, 10_000_i64).check(Some(&10_100)),
        GoalCheck {
            diff: Some(-100),
            met: false
        }
    );
    assert_eq!(
        Goal::new(GoalCmp::Lte, 0_i64).check(Some(&0)),
        GoalCheck {
            diff: Some(0),
            met: true
        }
    );
}

#[test]
fn average_costs_compare_exactly() {
    // ≤ 1650.00 at 1650.000000.
    let g = Goal::new(GoalCmp::Lte, px("1650.00"));
    let c = g.check(Some(&px("1650.000000")));
    assert!(c.met);
    assert_eq!(c.diff.map(|d| d.cmp_value(&Price::ZERO)), Some(Ordering::Equal));
    // ≤ 1650.00 at 1650.000001: −0.000001, not met (shown as −0.00 in red).
    let c = g.check(Some(&px("1650.000001")));
    assert!(!c.met);
    assert_eq!(c.diff, Some(px("-0.000001")));
    assert_eq!(c.diff.unwrap().to_string(), "-0.000001");
    // 1,654.4135 against ≤ 1,650.00 is −4.4135.
    assert_eq!(
        g.check(Some(&px("1654.413500"))),
        GoalCheck {
            diff: Some(px("-4.413500")),
            met: false
        }
    );
}

#[test]
fn no_position_has_no_average_cost() {
    let goals = cost_goal(GoalCmp::Lte, "200.00");
    // Flat now, and flat at the day's start.
    for now in [
        Holding::FLAT,
        Holding::live(0, Some(px("199.00")), Some(px("199.049800"))),
        open(0, Some("199.00"), 0, "0"),
    ] {
        assert_eq!(now.avg_cost, None);
        let c = evaluate_goals(&goals, &now);
        assert_eq!(c.avg_cost, Some(GoalCheck { diff: None, met: false }));
        assert!(!c.all_met());
    }
    // 100 shares bought at 199.00 for 19,904.98 with the fee.
    let now = open(100, Some("199.00"), 100, "19904.98");
    assert_eq!(now.avg_cost, Some(px("199.049800")));
    assert!(evaluate_goals(&goals, &now).all_met());
}

#[test]
fn market_values_need_a_price_unless_flat() {
    let goals = value_goal(GoalCmp::Gte, "0");
    // 500 shares without a previous close: no value, not met.
    let now = open(500, None, 500, "800000");
    assert_eq!(now.value, None);
    assert_eq!(
        evaluate_goals(&goals, &now).value,
        Some(GoalCheck { diff: None, met: false })
    );
    // flat without a previous close: the value is 0.
    let now = open(0, None, 0, "0");
    assert_eq!(now.value, Some(Amount::ZERO));
    assert_eq!(
        evaluate_goals(&goals, &now).value,
        Some(GoalCheck {
            diff: Some(Amount::ZERO),
            met: true
        })
    );
    // Live: the value at the latest price, 0 when flat.
    assert_eq!(
        Holding::live(15_000, Some(px("1710.00")), None).value,
        Some(amt("25650000"))
    );
    assert_eq!(Holding::live(0, None, None), Holding::FLAT);
    assert_eq!(market_value(-100_000, Some(px("1.08000"))), Some(amt("-108000")));
}

#[test]
fn every_goal_must_be_met() {
    // An account building the position, on 11-13: quantity and value met, the average cost not.
    let now = open(20_000, Some("1710.00"), 20_000, "33088270");
    let c = evaluate_goals(&example_goals(), &now);
    assert_eq!(
        c.qty,
        Some(GoalCheck {
            diff: Some(0),
            met: true
        })
    );
    assert_eq!(
        c.value,
        Some(GoalCheck {
            diff: Some(amt("-4200000")),
            met: true
        })
    );
    assert_eq!(
        c.avg_cost,
        Some(GoalCheck {
            diff: Some(px("-4.413500")),
            met: false
        })
    );
    assert!(!c.all_met());
    assert_eq!((c.mask(), c.met_mask(), c.unmet()), (0b111, 0b011, 1));
    assert!(!GoalChecks::default().all_met(), "nothing checked is not met");
}

// ========== Judgement ==========

fn assigned(today: &str) -> AssignmentState {
    AssignmentState::new(1, day(today))
}

#[test]
fn the_deadline_decides_a_miss() {
    let goals = qty_goal(GoalCmp::Gte, 20_000);
    let deadline = day("2026-11-15");
    let s = assigned("2026-11-11");
    // the day after the deadline, every goal met.
    let j = evaluate(&s, day("2026-11-16"), &goals, deadline, &live(20_000)).unwrap();
    assert_eq!(
        (j.status_before, j.status_after, j.is_final()),
        (TaskStatus::InProgress, TaskStatus::Achieved, true)
    );
    // the day after the deadline, not every goal met.
    let j = evaluate(&s, day("2026-11-16"), &goals, deadline, &live(19_900)).unwrap();
    assert_eq!((j.status_after, j.is_final()), (TaskStatus::Missed, true));
    // on or before the deadline, every goal met: achieved at once.
    for d in ["2026-11-12", "2026-11-15"] {
        let j = evaluate(&s, day(d), &goals, deadline, &live(20_000)).unwrap();
        assert_eq!((j.status_after, j.is_final()), (TaskStatus::Achieved, true), "{d}");
    }
    // On or before the deadline, not met: still in progress.
    let j = evaluate(&s, day("2026-11-15"), &goals, deadline, &live(19_900)).unwrap();
    assert_eq!((j.status_after, j.is_final()), (TaskStatus::InProgress, false));
}

#[test]
fn final_or_judged_assignments_make_no_row() {
    let goals = qty_goal(GoalCmp::Gte, 20_000);
    let deadline = day("2026-11-15");
    let mut s = assigned("2026-11-11");
    let j = evaluate(&s, day("2026-11-12"), &goals, deadline, &live(10_000)).unwrap();
    assert!(s.apply(&j));
    assert_eq!(
        (s.status, s.last_eval_day),
        (TaskStatus::InProgress, Some(day("2026-11-12")))
    );
    // the same day again.
    assert_eq!(evaluate(&s, day("2026-11-12"), &goals, deadline, &live(30_000)), None);
    assert!(!s.apply(&j), "a repeated judgement changes nothing");
    // once final, no further day judges it.
    let j = evaluate(&s, day("2026-11-13"), &goals, deadline, &live(20_000)).unwrap();
    assert!(s.apply(&j));
    assert_eq!(s.status, TaskStatus::Achieved);
    for d in ["2026-11-14", "2026-11-16", "2026-12-01"] {
        assert_eq!(evaluate(&s, day(d), &goals, deadline, &live(0)), None, "{d}");
    }
}

#[test]
fn a_late_evaluation_after_a_sale_is_not_exact() {
    // 1,000 of the 20,000 opening shares sold at 09:31, evaluated at 10:30.
    let at_day_open = DayOpen {
        q_open: 20_000,
        prev_close: Some(px("1710.00")),
        carry_qty: 20_000,
        carry_cost: amt("33088270"),
    };
    assert!(at_day_open.cost_exact());
    let late = DayOpen {
        carry_qty: 19_000,
        carry_cost: amt("31457862.50"),
        ..at_day_open
    };
    assert!(!late.cost_exact());
    let (exact, approx) = (at_day_open.holding(6), late.holding(6));
    assert_eq!(
        (exact.qty, exact.value),
        (approx.qty, approx.value),
        "quantity and value do not depend on the time"
    );
    assert_eq!(
        (exact.avg_cost, approx.avg_cost),
        (Some(px("1654.413500")), Some(px("1655.676973")))
    );
    // Both are above 1,650.00: the judgement is the same.
    let goals = cost_goal(GoalCmp::Lte, "1650.00");
    assert_eq!(
        evaluate_goals(&goals, &exact).all_met(),
        evaluate_goals(&goals, &approx).all_met()
    );
}

#[test]
fn a_sunday_deadline_ends_on_monday() {
    let goals = qty_goal(GoalCmp::Gte, 20_000);
    let s = assigned("2026-11-11");
    let j = evaluate(&s, day("2026-11-16"), &goals, day("2026-11-15"), &live(5_000)).unwrap();
    assert!(j.is_final());
    assert_eq!(j.status_after, TaskStatus::Missed);
    assert_eq!(
        j.close_day(),
        Some(day("2026-11-15")),
        "the Sunday, which holds Friday's close"
    );
    // The Saturday and Sunday are judged too, not finally.
    for d in ["2026-11-14", "2026-11-15"] {
        assert!(
            !evaluate(&s, day(d), &goals, day("2026-11-15"), &live(5_000))
                .unwrap()
                .is_final(),
            "{d}"
        );
    }
}

#[test]
fn average_costs_truncate_toward_zero() {
    assert_eq!(cost_scale(Market::CnA, "600519"), 6);
    let now = open(22_000, Some("1605.00"), 22_000, "36289070");
    assert_eq!(now.avg_cost, Some(px("1649.503181")), "not 1649.503182");
    assert_eq!(
        amt("36289070").per_qty_trunc(22_000, 6).unwrap().to_string(),
        "1649.503181"
    );
}

#[test]
fn the_day_of_creation_is_not_judged() {
    let goals = qty_goal(GoalCmp::Lte, 0);
    // Created 07:30 on 11-16: the 08:00 run of 11-16 does not judge it.
    let s = assigned("2026-11-16");
    assert!(!s.is_due(day("2026-11-16")));
    assert_eq!(
        evaluate(&s, day("2026-11-16"), &goals, day("2026-11-16"), &live(0)),
        None
    );
    // 11-17 judges the close of 11-16.
    let j = evaluate(&s, day("2026-11-17"), &goals, day("2026-11-16"), &live(0)).unwrap();
    assert_eq!(
        (j.status_after, j.close_day()),
        (TaskStatus::Achieved, Some(day("2026-11-16")))
    );
    assert!(!s.is_due(day("2026-11-15")), "nor any earlier day");
}

// ========== Revisions ==========

fn states(list: &[(&str, TaskStatus)]) -> BTreeMap<FullAccount, AssignmentState> {
    list.iter()
        .map(|(a, st)| {
            (
                acct(a),
                AssignmentState {
                    status: *st,
                    ..AssignmentState::new(1, day("2026-11-11"))
                },
            )
        })
        .collect()
}

fn nowhere(_: &FullAccount) -> Option<u64> {
    None
}

const NO_EDITS: AccountEdits<'static> = AccountEdits { add: &[], remove: &[] };

#[test]
fn a_substantive_change_reopens_final_assignments() {
    let mut st = states(&[
        ("A0010000001", TaskStatus::Achieved),
        ("A0010000002", TaskStatus::Missed),
        ("A0010000003", TaskStatus::InProgress),
    ]);
    let after = TaskContent {
        goals: TaskGoals {
            qty: Some(Goal::new(GoalCmp::Gte, 25_000)),
            ..example_goals()
        },
        deadline: day("2026-11-20"),
        ..content()
    };
    let today = day("2026-11-16");
    let plan = plan_revision(TaskState::Open, &content(), &after, &st, NO_EDITS, today, nowhere)
        .unwrap()
        .unwrap();
    assert_eq!(
        (plan.changed.clone(), plan.substantive),
        (vec![TaskField::Goals, TaskField::Deadline], true)
    );
    assert_eq!(plan.reopened, [acct("A0010000001"), acct("A0010000002")]);
    assert_eq!(plan.accounts.len(), 3);
    plan.apply(2, today, &mut st);
    for (a, s) in &st {
        assert_eq!(
            (s.status, s.status.is_final(), s.status_rev, s.judged_from),
            (TaskStatus::InProgress, false, 2, today),
            "{a}"
        );
        assert_eq!(s.assigned_rev, 1);
    }
    // The 11-17 run judges r2 for the first time.
    let s = st[&acct("A0010000001")];
    assert!(!s.is_due(today) && s.is_due(day("2026-11-17")));
    let j = evaluate(
        &s,
        day("2026-11-17"),
        &after.goals,
        after.deadline,
        &open(22_000, Some("1605.00"), 22_000, "36289070"),
    )
    .unwrap();
    assert_eq!(
        (j.rev, j.status_after, j.checks.qty.unwrap().diff),
        (2, TaskStatus::InProgress, Some(3_000))
    );
}

#[test]
fn a_note_change_keeps_every_status() {
    let mut st = states(&[
        ("A0010000001", TaskStatus::Achieved),
        ("A0010000002", TaskStatus::InProgress),
    ]);
    let before = st.clone();
    let after = TaskContent {
        note: Some("只改说明".into()),
        symbol_name: None,
        ..content()
    };
    let plan = plan_revision(
        TaskState::Open,
        &content(),
        &after,
        &st,
        NO_EDITS,
        day("2026-11-17"),
        nowhere,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        (plan.changed.clone(), plan.substantive, plan.reopened.len()),
        (vec![TaskField::SymbolName, TaskField::Note], false, 0)
    );
    plan.apply(3, day("2026-11-17"), &mut st);
    assert_eq!(st, before, "status, status revision and judged-from day stay");
    assert!(!content().is_substantive_change(&after));
}

#[test]
fn an_unchanged_write_makes_no_revision() {
    let st = states(&[("A0010000001", TaskStatus::InProgress)]);
    // The same values, a price written with more zeros, an account added that is already there
    // and one removed that is not.
    let same = TaskContent {
        goals: TaskGoals {
            avg_cost: Some(Goal::new(GoalCmp::Lte, px("1650.0000"))),
            ..example_goals()
        },
        ..content()
    };
    let edits = AccountEdits {
        add: &[acct("A0010000001")],
        remove: &[acct("A0010000009")],
    };
    assert_eq!(
        plan_revision(
            TaskState::Open,
            &content(),
            &same,
            &st,
            edits,
            day("2026-11-12"),
            nowhere
        ),
        Ok(None)
    );
    assert!(content().changed_fields(&same).is_empty());
}

#[test]
fn a_removed_account_leaves_the_task() {
    let mut st = states(&[
        ("A0010000001", TaskStatus::InProgress),
        ("A0010000002", TaskStatus::InProgress),
    ]);
    assert_eq!(TaskCounts::of(st.values()).total(), 2);
    let edits = AccountEdits {
        add: &[],
        remove: &[acct("A0010000002")],
    };
    let plan = plan_revision(
        TaskState::Open,
        &content(),
        &content(),
        &st,
        edits,
        day("2026-11-12"),
        nowhere,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        (plan.changed.clone(), plan.substantive, plan.removed.clone()),
        (vec![TaskField::Accounts], false, vec![acct("A0010000002")])
    );
    assert_eq!(plan.accounts, [acct("A0010000001")]);
    plan.apply(2, day("2026-11-12"), &mut st);
    let gone = st[&acct("A0010000002")];
    assert_eq!((gone.removed, gone.removed_rev), (true, Some(2)));
    assert!(!gone.is_due(day("2026-11-13")), "no longer judged");
    assert_eq!(
        evaluate(&gone, day("2026-11-13"), &example_goals(), day("2026-11-15"), &live(0)),
        None
    );
    let counts = TaskCounts::of(st.values());
    assert_eq!(
        (counts.total(), counts.in_progress),
        (1, 1),
        "the progress counts one account less"
    );
}

#[test]
fn a_removed_task_takes_no_writes() {
    let mut st = states(&[
        ("A0010000001", TaskStatus::InProgress),
        ("A0010000002", TaskStatus::Achieved),
    ]);
    assert_eq!(
        remove_task(TaskState::Open, 4, &mut st),
        Ok(vec![acct("A0010000001"), acct("A0010000002")])
    );
    assert!(st.values().all(|s| s.removed && s.removed_rev == Some(4)));
    assert_eq!(TaskCounts::of(st.values()).total(), 0);
    let after = TaskContent {
        deadline: day("2026-11-30"),
        ..content()
    };
    let refused = plan_revision(
        TaskState::Removed,
        &content(),
        &after,
        &st,
        NO_EDITS,
        day("2026-11-12"),
        nowhere,
    )
    .unwrap_err();
    assert_eq!(refused, TaskRefusal::Removed);
    assert_eq!(
        (refused.code(), refused.code().code()),
        (ManagerErrorCode::TaskRemoved, 5104)
    );
    assert_eq!(remove_task(TaskState::Removed, 5, &mut st), Err(TaskRefusal::Removed));
    let e = refused.to_error();
    assert_eq!((e.code, e.slug.as_str(), e.reason), (5104, "task_removed", None));
}

#[test]
fn a_revision_between_reading_and_writing_skips_the_judgement() {
    let mut st = states(&[("A0010000001", TaskStatus::InProgress)]);
    let s = st[&acct("A0010000001")];
    // The run reads the position and judges under r1 ...
    let j = evaluate(
        &s,
        day("2026-11-13"),
        &example_goals(),
        day("2026-11-15"),
        &live(20_000),
    )
    .unwrap();
    assert_eq!(j.rev, 1);
    // ... a substantive change makes r2 before the judgement is written ...
    let after = TaskContent {
        deadline: day("2026-11-20"),
        ..content()
    };
    plan_revision(
        TaskState::Open,
        &content(),
        &after,
        &st,
        NO_EDITS,
        day("2026-11-13"),
        nowhere,
    )
    .unwrap()
    .unwrap()
    .apply(2, day("2026-11-13"), &mut st);
    // ... so the judgement is skipped.
    let s = st.get_mut(&acct("A0010000001")).unwrap();
    assert!(!s.apply(&j));
    assert_eq!((s.status_rev, s.last_eval_day), (2, None));
}

#[test]
fn a_judgement_records_its_revision() {
    let mut s = AssignmentState {
        status_rev: 3,
        ..assigned("2026-11-11")
    };
    s.assigned_rev = 1;
    let goals = example_goals();
    let j = evaluate(
        &s,
        day("2026-11-12"),
        &goals,
        day("2026-11-15"),
        &open(12_000, Some("1700.00"), 12_000, "19564890"),
    )
    .unwrap();
    assert_eq!((j.rev, &j.goals, j.deadline), (3, &goals, day("2026-11-15")));
    let e = j.to_eval(
        1_762_905_604_000_000,
        false,
        true,
        Some(px("1700.00")),
        MarkKind::Close,
        1_762_844_400_000_000,
    );
    assert_eq!(
        (e.day, e.rev, e.status, e.qty),
        (day("2026-11-12"), 3, TaskStatus::InProgress, 12_000)
    );
    assert_eq!((e.value, e.avg_cost), (Some(amt("20400000")), Some(px("1630.407500"))));
    assert_eq!(e.goals, j.checks);
    assert_eq!((e.met(), e.close_day()), (false, Some(day("2026-11-11"))));
}

#[test]
fn a_substantive_change_needs_a_deadline_from_today() {
    let st = states(&[("A0010000001", TaskStatus::Missed)]);
    let today = day("2026-11-16");
    let past = TaskContent {
        goals: qty_goal(GoalCmp::Gte, 30_000),
        ..content()
    };
    let refused = plan_revision(TaskState::Closed, &content(), &past, &st, NO_EDITS, today, nowhere).unwrap_err();
    assert_eq!(refused.reason(), Some(TaskInvalidReason::DeadlinePast));
    let e = refused.to_error();
    assert_eq!(
        (e.code, e.slug.as_str(), e.reason.as_deref()),
        (4106, "task_invalid", Some("deadline_past"))
    );
    // A note may still be added to an expired task.
    let note = TaskContent {
        note: Some("补注".into()),
        ..content()
    };
    assert!(
        plan_revision(TaskState::Closed, &content(), &note, &st, NO_EDITS, today, nowhere)
            .unwrap()
            .is_some()
    );
    // A deadline of today is fine; a new task checks the same rule.
    let today_deadline = TaskContent {
        deadline: today,
        ..past
    };
    assert!(plan_revision(
        TaskState::Closed,
        &content(),
        &today_deadline,
        &st,
        NO_EDITS,
        today,
        nowhere
    )
    .unwrap()
    .is_some());
    assert!(check_deadline(today, today).is_ok());
    assert_eq!(
        check_deadline(day("2026-11-10"), day("2026-11-11"))
            .unwrap_err()
            .reason(),
        Some(TaskInvalidReason::DeadlinePast)
    );
}

#[test]
fn reopening_into_an_overlap_is_refused() {
    let st = states(&[
        ("A0010000001", TaskStatus::Achieved),
        ("A0010000002", TaskStatus::InProgress),
    ]);
    let after = TaskContent {
        deadline: day("2026-11-20"),
        ..content()
    };
    // A0010000001 got task 31 of the same symbol after this one was achieved.
    let elsewhere = |a: &FullAccount| (*a == acct("A0010000001")).then_some(31);
    let refused = plan_revision(
        TaskState::Open,
        &content(),
        &after,
        &st,
        NO_EDITS,
        day("2026-11-16"),
        elsewhere,
    )
    .unwrap_err();
    let TaskRefusal::Invalid {
        reason,
        accounts,
        tasks,
        ..
    } = &refused
    else {
        panic!("not invalid")
    };
    assert_eq!(
        (reason, accounts.as_slice(), tasks.as_slice()),
        (&TaskInvalidReason::Overlap, &[acct("A0010000001")][..], &[31][..])
    );
    let e = refused.to_error();
    assert_eq!(e.reason.as_deref(), Some("overlap"));
    assert!(e.message.ends_with("; accounts A0010000001; tasks 31"), "{}", e.message);
    // A note change reopens nobody and is not checked.
    let note = TaskContent {
        note: Some("x".into()),
        ..content()
    };
    assert!(plan_revision(
        TaskState::Open,
        &content(),
        &note,
        &st,
        NO_EDITS,
        day("2026-11-16"),
        elsewhere
    )
    .is_ok());
    // An added account is checked.
    let add = AccountEdits {
        add: &[acct("A0010000003")],
        remove: &[],
    };
    let on_3 = |a: &FullAccount| (*a == acct("A0010000003")).then_some(40);
    assert_eq!(
        plan_revision(
            TaskState::Open,
            &content(),
            &content(),
            &st,
            add,
            day("2026-11-16"),
            on_3
        )
        .unwrap_err()
        .reason(),
        Some(TaskInvalidReason::Overlap)
    );
    // A new symbol checks every account staying, in progress ones included.
    let moved = TaskContent {
        symbol: "000001".into(),
        symbol_name: None,
        ..content()
    };
    let on_2 = |a: &FullAccount| (*a == acct("A0010000002")).then_some(41);
    assert_eq!(
        plan_revision(
            TaskState::Open,
            &content(),
            &moved,
            &st,
            NO_EDITS,
            day("2026-11-12"),
            on_2
        )
        .unwrap_err()
        .reason(),
        Some(TaskInvalidReason::Overlap)
    );
    assert!(check_overlap([acct("A0010000002")].iter(), nowhere).is_ok());
}

#[test]
fn an_account_added_again_starts_over_in_its_row() {
    let mut st = states(&[
        ("A0010000001", TaskStatus::InProgress),
        ("A0010000002", TaskStatus::InProgress),
    ]);
    st.get_mut(&acct("A0010000002")).unwrap().last_eval_day = Some(day("2026-11-12"));
    let remove = AccountEdits {
        add: &[],
        remove: &[acct("A0010000002")],
    };
    plan_revision(
        TaskState::Open,
        &content(),
        &content(),
        &st,
        remove,
        day("2026-11-12"),
        nowhere,
    )
    .unwrap()
    .unwrap()
    .apply(2, day("2026-11-12"), &mut st);
    assert!(st[&acct("A0010000002")].removed);
    let add = AccountEdits {
        add: &[acct("A0010000002")],
        remove: &[],
    };
    let plan = plan_revision(
        TaskState::Open,
        &content(),
        &content(),
        &st,
        add,
        day("2026-11-14"),
        nowhere,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        (plan.added.clone(), plan.changed.clone()),
        (vec![acct("A0010000002")], vec![TaskField::Accounts])
    );
    plan.apply(3, day("2026-11-14"), &mut st);
    assert_eq!(st.len(), 2, "the same row");
    let s = st[&acct("A0010000002")];
    assert_eq!(
        s,
        AssignmentState {
            status: TaskStatus::InProgress,
            removed: false,
            assigned_rev: 3,
            status_rev: 3,
            removed_rev: None,
            judged_from: day("2026-11-14"),
            last_eval_day: None,
        }
    );
    // A new account gets a new row the same way.
    let add = AccountEdits {
        add: &[acct("A0010000005")],
        remove: &[],
    };
    plan_revision(
        TaskState::Open,
        &content(),
        &content(),
        &st,
        add,
        day("2026-11-14"),
        nowhere,
    )
    .unwrap()
    .unwrap()
    .apply(4, day("2026-11-14"), &mut st);
    assert_eq!(st[&acct("A0010000005")], AssignmentState::new(4, day("2026-11-14")));
}

// ========== Whole tasks ==========

#[test]
fn two_accounts_build_a_position() {
    let goals = example_goals();
    let deadline = day("2026-11-15");
    let mut a1 = assigned("2026-11-11");
    let mut a2 = assigned("2026-11-11");
    // A0010000001 buys 12,000, 8,000 and 2,000 shares on 11-11, 11-12 and 11-13.
    let days_1 = [
        (
            "2026-11-12",
            open(12_000, Some("1700.00"), 12_000, "19564890"),
            "20400000",
            "1630.407500",
            TaskStatus::InProgress,
        ),
        (
            "2026-11-13",
            open(20_000, Some("1710.00"), 20_000, "33088270"),
            "34200000",
            "1654.413500",
            TaskStatus::InProgress,
        ),
        (
            "2026-11-14",
            open(22_000, Some("1605.00"), 22_000, "36289070"),
            "35310000",
            "1649.503181",
            TaskStatus::Achieved,
        ),
    ];
    for (d, now, value, cost, status) in days_1 {
        assert_eq!((now.value, now.avg_cost), (Some(amt(value)), Some(px(cost))), "{d}");
        let j = evaluate(&a1, day(d), &goals, deadline, &now).unwrap();
        assert_eq!(j.status_after, status, "{d}");
        assert!(a1.apply(&j));
    }
    let first = open(12_000, Some("1700.00"), 12_000, "19564890");
    let c = evaluate_goals(&goals, &first);
    assert_eq!(
        (c.qty.unwrap().diff, c.value.unwrap().diff, c.avg_cost.unwrap().diff),
        (Some(8_000), Some(amt("9600000")), Some(px("19.592500")))
    );
    assert_eq!(
        evaluate(&a1, day("2026-11-16"), &goals, deadline, &first),
        None,
        "achieved for good"
    );
    // A0010000002 holds 5,000 shares at 1,500.000000 and does nothing.
    for (d, close) in [
        ("2026-11-12", "1700.00"),
        ("2026-11-13", "1710.00"),
        ("2026-11-14", "1605.00"),
        ("2026-11-15", "1605.00"),
    ] {
        let j = evaluate(
            &a2,
            day(d),
            &goals,
            deadline,
            &open(5_000, Some(close), 5_000, "7500000"),
        )
        .unwrap();
        assert_eq!(j.status_after, TaskStatus::InProgress, "{d}");
        assert_eq!(j.holding.avg_cost, Some(px("1500.000000")));
        assert!(a2.apply(&j));
    }
    let j = evaluate(
        &a2,
        day("2026-11-16"),
        &goals,
        deadline,
        &open(5_000, Some("1605.00"), 5_000, "7500000"),
    )
    .unwrap();
    assert_eq!(
        (j.status_after, j.holding.value),
        (TaskStatus::Missed, Some(amt("8025000")))
    );
    assert!(a2.apply(&j));
    let st = [a1, a2];
    assert_eq!(
        TaskCounts::of(st.iter()),
        TaskCounts {
            in_progress: 0,
            achieved: 1,
            missed: 1
        }
    );
    assert_eq!(task_state(st.iter()), TaskState::Closed);
    assert_eq!(task_state([assigned("2026-11-11")].iter()), TaskState::Open);
}

#[test]
fn reducing_a_position() {
    let goals = qty_goal(GoalCmp::Lte, 10_000);
    let deadline = day("2026-11-13");
    let s = assigned("2026-11-11");
    // 2a: 20,000 of 30,000 sold on 11-12.
    let j = evaluate(&s, day("2026-11-13"), &goals, deadline, &live(10_000)).unwrap();
    assert_eq!(j.status_after, TaskStatus::Achieved);
    // 2b: 19,900 sold: −1 lot short of the goal, missed the day after the deadline.
    let mut s2 = s;
    let j = evaluate(&s2, day("2026-11-13"), &goals, deadline, &live(10_100)).unwrap();
    assert_eq!(
        (j.status_after, j.checks.qty.unwrap().diff),
        (TaskStatus::InProgress, Some(-100))
    );
    assert!(s2.apply(&j));
    assert_eq!(
        evaluate(&s2, day("2026-11-14"), &goals, deadline, &live(10_100))
            .unwrap()
            .status_after,
        TaskStatus::Missed
    );
}

// ========== Shapes ==========

#[test]
fn goal_shapes() {
    let ok = example_goals();
    assert!(ok.check_shape(Market::CnA, "600519").is_ok());
    assert!(ok.check_lot(Market::CnA).is_ok());
    assert!(TaskGoals::default()
        .check_shape(Market::CnA, "600519")
        .unwrap_err()
        .contains("at least one"));
    assert!(
        value_goal(GoalCmp::Gte, "-1")
            .check_shape(Market::CnA, "600519")
            .is_err(),
        "no negative A-share value"
    );
    assert!(
        value_goal(GoalCmp::Lte, "-108000.00")
            .check_shape(Market::Fx, "EURUSD")
            .is_ok(),
        "an FX short value"
    );
    assert!(
        value_goal(GoalCmp::Gte, "0.001")
            .check_shape(Market::CnA, "600519")
            .is_err(),
        "below the minor unit"
    );
    assert!(
        value_goal(GoalCmp::Gte, "100.5")
            .check_shape(Market::Fx, "USDJPY")
            .is_err(),
        "JPY has no minor unit"
    );
    assert!(cost_goal(GoalCmp::Lte, "0").check_shape(Market::CnA, "600519").is_err());
    assert!(
        cost_goal(GoalCmp::Lte, "1650.001")
            .check_shape(Market::CnA, "600519")
            .is_err(),
        "more decimals than the price"
    );
    assert!(
        cost_goal(GoalCmp::Lte, "1650.0000")
            .check_shape(Market::CnA, "600519")
            .is_ok(),
        "trailing zeros do not count"
    );
    assert!(cost_goal(GoalCmp::Lte, "1.08345")
        .check_shape(Market::Fx, "EURUSD")
        .is_ok());
    for bad in [150, -100, 20_050] {
        assert!(qty_goal(GoalCmp::Gte, bad).check_lot(Market::CnA).is_err(), "{bad}");
    }
    assert!(qty_goal(GoalCmp::Lte, 0).check_lot(Market::CnA).is_ok());
    assert!(
        qty_goal(GoalCmp::Lte, -150_000).check_lot(Market::Fx).is_ok(),
        "FX has no lots"
    );
    assert_eq!((ok.mask(), ok.kinds()), (0b111, GoalKind::ALL.to_vec()));
    assert_eq!(cost_goal(GoalCmp::Lte, "1").mask(), GoalKind::AvgCost.bit());
    assert!(ok.same_as(&ok.clone()));
    assert!(
        !ok.same_as(&TaskGoals {
            qty: Some(Goal::new(GoalCmp::Lte, 20_000)),
            ..ok.clone()
        }),
        "the direction counts"
    );
    assert!(!ok.same_as(&TaskGoals {
        value: None,
        ..ok.clone()
    }));
    assert_eq!(
        [GoalKind::Qty, GoalKind::Value, GoalKind::AvgCost].map(GoalKind::default_cmp),
        [GoalCmp::Gte, GoalCmp::Gte, GoalCmp::Lte]
    );
}

#[test]
fn content_rules_and_the_substantive_predicate() {
    assert!(content().validate().is_ok());
    for bad in [
        TaskContent {
            symbol: "EURUSD".into(),
            ..content()
        },
        TaskContent {
            ccy: Ccy::USD,
            ..content()
        },
        TaskContent {
            symbol_name: Some(String::new()),
            ..content()
        },
        TaskContent {
            symbol_name: Some("名".repeat(MAX_SYMBOL_NAME_CHARS + 1)),
            ..content()
        },
        TaskContent {
            note: Some("说".repeat(MAX_NOTE_CHARS + 1)),
            ..content()
        },
        TaskContent {
            note: Some("a\nb".into()),
            ..content()
        },
        TaskContent {
            goals: TaskGoals::default(),
            ..content()
        },
    ] {
        assert!(bad.validate().is_err(), "{bad:?}");
    }
    assert!(TaskContent {
        note: Some("说".repeat(MAX_NOTE_CHARS)),
        symbol_name: Some("名".repeat(MAX_SYMBOL_NAME_CHARS)),
        ..content()
    }
    .validate()
    .is_ok());
    // Every field of the content, and which are substantive.
    let cases = [
        (
            TaskContent {
                market: Market::Fx,
                symbol: "EURUSD".into(),
                ccy: Ccy::USD,
                ..content()
            },
            vec![TaskField::Market, TaskField::Symbol],
            true,
        ),
        (
            TaskContent {
                symbol: "000001".into(),
                ..content()
            },
            vec![TaskField::Symbol],
            true,
        ),
        (
            TaskContent {
                symbol_name: None,
                ..content()
            },
            vec![TaskField::SymbolName],
            false,
        ),
        (
            TaskContent {
                goals: qty_goal(GoalCmp::Gte, 20_000),
                ..content()
            },
            vec![TaskField::Goals],
            true,
        ),
        (
            TaskContent {
                deadline: day("2026-11-20"),
                ..content()
            },
            vec![TaskField::Deadline],
            true,
        ),
        (
            TaskContent {
                note: None,
                ..content()
            },
            vec![TaskField::Note],
            false,
        ),
    ];
    for (after, fields, substantive) in cases {
        assert_eq!(content().changed_fields(&after), fields);
        assert_eq!(content().is_substantive_change(&after), substantive, "{fields:?}");
        assert_eq!(is_substantive(&fields), substantive);
    }
    assert!(!is_substantive(&[
        TaskField::Accounts,
        TaskField::Note,
        TaskField::SymbolName
    ]));
    assert_eq!(
        TaskField::ALL.map(TaskField::is_substantive),
        [true, true, false, true, true, false, false]
    );
    // Change masks.
    assert_eq!(TaskField::ALL.map(TaskField::bit), [1, 2, 4, 8, 16, 32, 64]);
    assert_eq!(TaskField::mask(&[TaskField::Goals, TaskField::Deadline]), 0b1_1000);
    assert_eq!(
        TaskField::from_mask(0b1001_1000),
        vec![TaskField::Goals, TaskField::Deadline],
        "unknown bits are ignored"
    );
}

#[test]
fn small_types_have_wire_and_text_forms() {
    for c in [GoalCmp::Gte, GoalCmp::Lte] {
        assert_eq!(GoalCmp::from_u8(c.as_u8()), Some(c));
        assert_eq!(serde_json::to_value(c).unwrap(), c.as_str());
    }
    assert_eq!(
        (GoalCmp::from_u8(0), GoalCmp::Gte.symbol(), GoalCmp::Lte.symbol()),
        (None, "≥", "≤")
    );
    for s in TaskStatus::ALL {
        assert_eq!(TaskStatus::from_u8(s.as_u8()), Some(s));
        assert_eq!(serde_json::to_value(s).unwrap(), s.as_str());
    }
    assert_eq!(TaskStatus::ALL.map(TaskStatus::is_final), [false, true, true]);
    assert_eq!(TaskStatus::from_u8(3), None);
    for s in TaskState::ALL {
        assert_eq!(serde_json::to_value(s).unwrap(), s.as_str());
    }
    for o in RevisionOp::ALL {
        assert_eq!(serde_json::to_value(o).unwrap(), o.as_str());
    }
    for r in TaskInvalidReason::ALL {
        assert_eq!(serde_json::to_value(r).unwrap(), r.as_str());
        assert_eq!(TaskInvalidReason::parse(r.as_str()), Some(r));
    }
    assert_eq!(TaskInvalidReason::parse("nope"), None);
    assert_eq!(
        (
            EvalBasis::from_u8(1),
            EvalBasis::from_u8(0),
            EvalBasis::DayOpen.as_str()
        ),
        (Some(EvalBasis::DayOpen), None, "day_open")
    );
    for f in TaskField::ALL {
        assert_eq!(serde_json::to_value(f).unwrap(), f.as_str());
    }
    assert_eq!(serde_json::to_value(GoalKind::AvgCost).unwrap(), "avg_cost");
    // Days.
    assert_eq!(day_after(day("2026-12-31")), Some(day("2027-01-01")));
    assert_eq!(day_before(day("2026-03-01")), Some(day("2026-02-28")));
    assert_eq!(
        (
            days_between(day("2026-11-12"), day("2026-11-15")),
            days_between(day("2026-11-15"), day("2026-11-12"))
        ),
        (3, -3)
    );
    assert_eq!(
        repeated_accounts(&[acct("A0010000001"), acct("A0010000002"), acct("A0010000001")]),
        [acct("A0010000001")]
    );
}

// ========== JSON ==========

fn eval_1112() -> TaskEval {
    TaskEval {
        day: day("2026-11-12"),
        rev: 2,
        at_us: 1_762_905_604_000_000,
        basis: EvalBasis::DayOpen,
        status: TaskStatus::InProgress,
        late: false,
        cost_exact: true,
        qty: 12_000,
        value: Some(amt("20400000.00")),
        avg_cost: Some(px("1630.407500")),
        mark: Some(px("1700.00")),
        mark_kind: MarkKind::Close,
        mark_ts_us: 1_762_844_400_000_000,
        goals: GoalChecks {
            qty: Some(GoalCheck {
                diff: Some(8_000),
                met: false,
            }),
            value: Some(GoalCheck {
                diff: Some(amt("9600000")),
                met: false,
            }),
            avg_cost: Some(GoalCheck {
                diff: Some(px("19.592500")),
                met: true,
            }),
        },
    }
}

fn entry() -> TaskEntry {
    TaskEntry {
        task_id: 12,
        rev: 3,
        rev_us: 1_762_913_100_000_000,
        changed: vec![TaskField::Goals, TaskField::Deadline],
        substantive: true,
        market: Market::CnA,
        symbol: "600519".into(),
        symbol_name: Some("贵州茅台".into()),
        ccy: Ccy::CNY,
        goals: example_goals(),
        prev: Some(PrevGoals {
            rev: 2,
            goals: qty_goal(GoalCmp::Gte, 15_000),
            deadline: day("2026-11-13"),
        }),
        deadline: day("2026-11-15"),
        last_trading_day: Some(day("2026-11-13")),
        note: Some("分三天建仓，避开午盘".into()),
        status: TaskStatus::InProgress,
        status_rev: 3,
        judged_from: day("2026-11-12"),
        assigned_us: 1_762_826_520_000_000,
        ended_us: None,
        created_by: "mgr_a001".into(),
        last_eval: Some(eval_1112()),
    }
}

/// A final assignment without a name, a note or a price: the shortest entry.
fn entry_plain() -> TaskEntry {
    TaskEntry {
        task_id: 15,
        rev: 1,
        rev_us: 1_762_826_000_000_000,
        changed: vec![],
        substantive: false,
        market: Market::CnA,
        symbol: "000001".into(),
        symbol_name: None,
        ccy: Ccy::CNY,
        goals: qty_goal(GoalCmp::Lte, 10_000),
        prev: None,
        deadline: day("2026-11-13"),
        last_trading_day: None,
        note: None,
        status: TaskStatus::Achieved,
        status_rev: 1,
        judged_from: day("2026-11-11"),
        assigned_us: 1_762_826_000_000_000,
        ended_us: Some(1_762_992_000_000_000),
        created_by: "mgr_a001".into(),
        last_eval: Some(TaskEval {
            day: day("2026-11-13"),
            rev: 1,
            at_us: 1_762_992_000_000_000,
            basis: EvalBasis::DayOpen,
            status: TaskStatus::Achieved,
            late: true,
            cost_exact: false,
            qty: 10_000,
            value: None,
            avg_cost: None,
            mark: None,
            mark_kind: MarkKind::None,
            mark_ts_us: 0,
            goals: GoalChecks {
                qty: Some(GoalCheck {
                    diff: Some(0),
                    met: true,
                }),
                ..GoalChecks::default()
            },
        }),
    }
}

#[test]
fn entries_have_the_documented_json() {
    let v = serde_json::to_value(entry()).unwrap();
    assert_eq!(
        v["goals"],
        json!({"qty": {"cmp": "gte", "value": 20000}, "value": {"cmp": "gte", "value": "30000000"}, "avg_cost": {"cmp": "lte", "value": "1650.00"}})
    );
    assert_eq!(
        v["prev"],
        json!({"rev": 2, "goals": {"qty": {"cmp": "gte", "value": 15000}}, "deadline": "2026-11-13"})
    );
    assert_eq!(
        (v["changed"].clone(), v["substantive"].clone(), v["status"].clone()),
        (json!(["goals", "deadline"]), json!(true), json!("in_progress"))
    );
    assert_eq!(
        v["last_eval"],
        json!({"day": "2026-11-12", "rev": 2, "at_us": 1_762_905_604_000_000_i64, "basis": "day_open", "status": "in_progress", "late": false, "cost_exact": true,
               "qty": 12000, "value": "20400000", "avg_cost": "1630.407500", "mark": "1700.00", "mark_kind": "close", "mark_ts_us": 1_762_844_400_000_000_i64,
               "goals": {"qty": {"diff": 8000, "met": false}, "value": {"diff": "9600000", "met": false}, "avg_cost": {"diff": "19.592500", "met": true}}})
    );
    assert!(v.get("final").is_none() && v.get("ended_us").is_none());
    assert_eq!(serde_json::from_value::<TaskEntry>(v).unwrap(), entry());
    // Absent optional fields are left out.
    let v = serde_json::to_value(entry_plain()).unwrap();
    let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    for absent in ["changed", "symbol_name", "prev", "last_trading_day", "note"] {
        assert!(!keys.contains(&absent), "{absent} in {keys:?}");
    }
    let eval = v["last_eval"].as_object().unwrap();
    assert!(!eval.contains_key("value") && !eval.contains_key("avg_cost") && !eval.contains_key("mark"));
    assert_eq!(v["last_eval"]["goals"], json!({"qty": {"diff": 0, "met": true}}));
    assert_eq!(serde_json::from_value::<TaskEntry>(v).unwrap(), entry_plain());
    assert!(entry().validate().is_ok() && entry_plain().validate().is_ok());
    assert!(!entry().is_final() && entry_plain().is_final());
    let mut bad = entry();
    bad.prev.as_mut().unwrap().rev = 3;
    assert!(bad.validate().is_err());
    assert!(TaskEntry {
        status_rev: 4,
        ..entry()
    }
    .validate()
    .is_err());
    assert!(TaskEntry {
        created_by: String::new(),
        ..entry()
    }
    .validate()
    .is_err());
}

#[test]
fn goal_json_reads_and_refuses() {
    let g: TaskGoals = serde_json::from_value(
        json!({"qty": {"cmp": "lte", "value": -100000}, "value": {"cmp": "lte", "value": "-108000.00"}}),
    )
    .unwrap();
    assert_eq!(
        (g.qty, g.value),
        (
            Some(Goal::new(GoalCmp::Lte, -100_000)),
            Some(Goal::new(GoalCmp::Lte, amt("-108000")))
        )
    );
    // A market value may be a whole number; an average cost is always text.
    let g: TaskGoals = serde_json::from_value(json!({"value": {"cmp": "gte", "value": 30000000}})).unwrap();
    assert_eq!(g.value.unwrap().value, amt("30000000"));
    for bad in [
        json!({"qty": {"cmp": "gt", "value": 1}}),
        json!({"qty": {"cmp": "gte"}}),
        json!({"qty": {"value": 1}}),
        json!({"qty": {"cmp": "gte", "value": "1"}}),
        json!({"avg_cost": {"cmp": "lte", "value": 1650}}),
        json!({"avg_cost": {"cmp": "lte", "value": "1,650.00"}}),
        json!({"value": {"cmp": "gte", "value": "abc"}}),
    ] {
        assert!(serde_json::from_value::<TaskGoals>(bad.clone()).is_err(), "{bad}");
    }
    // An unknown goal kind is ignored: the goals read as empty and fail the shape check.
    let g: TaskGoals = serde_json::from_value(json!({"price": {"cmp": "lte", "value": "1"}})).unwrap();
    assert!(g.is_empty());
    let checks: GoalCheck<Price> = serde_json::from_value(json!({"diff": null, "met": false})).unwrap();
    assert_eq!(checks, GoalCheck { diff: None, met: false });
    let content: TaskContent = serde_json::from_str(r#"{"market":"cna","symbol":"600519","ccy":"CNY","goals":{"qty":{"cmp":"gte","value":20000}},"deadline":"2026-11-15"}"#).unwrap();
    assert_eq!((content.symbol_name, content.note), (None, None));
    let day_open: DayOpen = serde_json::from_value(
        json!({"q_open": 20000, "prev_close": "1710.00", "carry_qty": 20000, "carry_cost": "33088270"}),
    )
    .unwrap();
    assert_eq!(day_open.holding(6).avg_cost, Some(px("1654.413500")));
    assert_eq!(
        serde_json::to_value(day_open).unwrap(),
        json!({"q_open": 20000, "prev_close": "1710.00", "carry_qty": 20000, "carry_cost": "33088270"})
    );
}

#[test]
fn changes_are_detected_by_fingerprint() {
    let a = entry();
    let b = entry_plain();
    assert_eq!(
        changed_task_ids(&[a.clone(), b.clone()], &[a.clone(), b.clone()]),
        Vec::<u64>::new()
    );
    // A new note alone is not announced; a revision, a status, a judgement, or a task gone is.
    assert_eq!(
        changed_task_ids(
            std::slice::from_ref(&a),
            &[TaskEntry {
                note: None,
                ..a.clone()
            }]
        ),
        Vec::<u64>::new()
    );
    assert_eq!(
        changed_task_ids(std::slice::from_ref(&a), &[TaskEntry { rev: 4, ..a.clone() }]),
        [12]
    );
    assert_eq!(
        changed_task_ids(
            std::slice::from_ref(&a),
            &[TaskEntry {
                status: TaskStatus::Achieved,
                ..a.clone()
            }]
        ),
        [12]
    );
    let mut judged = a.clone();
    judged.last_eval.as_mut().unwrap().day = day("2026-11-13");
    assert_eq!(changed_task_ids(&[a.clone(), b.clone()], &[judged]), [12, 15]);
    assert_eq!(changed_task_ids(&[], std::slice::from_ref(&b)), [15]);
    // The live differences use the current goals.
    let c = a.live_checks(&Holding::live(15_000, Some(px("1710.00")), Some(px("1640.1000"))));
    assert_eq!(
        (c.qty.unwrap().diff, c.value.unwrap().diff, c.avg_cost.unwrap().diff),
        (Some(5_000), Some(amt("4350000")), Some(px("9.9000")))
    );
    assert_eq!(a.content(), content());
}

// ========== Body kind 10 ==========

fn tasks() -> Tasks {
    Tasks {
        header: TasksHeader {
            generation: 1234,
            published_us: 1_762_905_610_000_000,
            last_eval_day: Some(day("2026-11-12")),
        },
        entries: vec![entry(), entry_plain()],
    }
}

fn round_trip(resp: &QueryResponse) -> QueryResponse {
    let frame = Downstream::QueryResponse(resp.clone()).to_frame().unwrap();
    let (raw, used) = decode_frame(&frame).unwrap().unwrap();
    assert_eq!(used, frame.len());
    let Downstream::QueryResponse(back) = Downstream::from_raw(&raw).unwrap() else {
        panic!("not a query response")
    };
    back
}

#[test]
fn task_answers_round_trip() {
    let parts = tasks().answer(21);
    assert_eq!(parts.len(), 1);
    assert_eq!((parts[0].request_id, parts[0].is_last, parts[0].status), (21, true, 0));
    let back = round_trip(&parts[0]);
    assert_eq!(back, parts[0]);
    let QueryBody::Tasks(items) = back.body else {
        panic!("not tasks")
    };
    assert_eq!(items.len(), 4, "header, two tasks and one previous-goals item");
    assert!(matches!(
        (&items[0], &items[1], &items[2], &items[3]),
        (
            TasksItem::Header(_),
            TasksItem::Task(_),
            TasksItem::Prev { task_id: 12, .. },
            TasksItem::Task(_)
        )
    ));
    let t = Tasks::from_items(items).unwrap();
    assert_eq!(t, tasks());
    assert_eq!(t.entry(15).map(|e| e.status), Some(TaskStatus::Achieved));
    // A header alone, before the first view.
    let empty = Tasks {
        header: TasksHeader::default(),
        entries: vec![],
    };
    let QueryBody::Tasks(items) = round_trip(&empty.clone().answer(1)[0]).body else {
        panic!("not tasks")
    };
    assert_eq!(Tasks::from_items(items).unwrap(), empty);
    // An error status without a body, as for any other kind.
    let refused = QueryResponse {
        request_id: 2,
        is_last: true,
        status: 4004,
        body: QueryBody::Empty,
    };
    assert_eq!(round_trip(&refused), refused);
}

#[test]
fn task_items_are_as_long_as_they_say() {
    for item in tasks().into_items() {
        let mut out = Vec::new();
        item.encode(&mut out).unwrap();
        assert_eq!(out.len(), item.encoded_len(), "{item:?}");
        assert_eq!(
            usize::from(u16::from_be_bytes([out[1], out[2]])),
            out.len() - ITEM_PREFIX_LEN
        );
    }
    assert_eq!(
        (HEADER_LEN, GOALS_LEN, EVAL_LEN, TASK_FIXED_LEN, PREV_LEN),
        (20, 37, 110, 211, 53)
    );
}

#[test]
fn task_body_layout_matches_the_spec() {
    let items = vec![
        TasksItem::Header(tasks().header),
        TasksItem::Task(Box::new(TaskEntry { prev: None, ..entry() })),
    ];
    let resp = QueryResponse {
        request_id: 7,
        is_last: true,
        status: 0,
        body: QueryBody::Tasks(items),
    };
    let p = Downstream::QueryResponse(resp).encode_payload().unwrap();
    assert_eq!(&p[..4], &7u32.to_be_bytes());
    assert_eq!(p[4], 10, "body kind of the tasks");
    assert_eq!(&p[8..12], &2u32.to_be_bytes(), "count");
    assert_eq!(p[12], AMOUNT_SCALE, "amount scale");
    // Header at 13: kind, length 20, generation, published_us, last_eval_day.
    assert_eq!((p[13], &p[14..16]), (ITEM_HEADER, &20u16.to_be_bytes()[..]));
    assert_eq!(&p[16..24], &1234u64.to_be_bytes());
    assert_eq!(&p[24..32], &1_762_905_610_000_000i64.to_be_bytes());
    assert_eq!(&p[32..36], &20261112u32.to_be_bytes());
    // Task at 36.
    let name = "贵州茅台".len();
    let note = "分三天建仓，避开午盘".len();
    let len = TASK_FIXED_LEN + 6 + name + 8 + note;
    assert_eq!((p[36], &p[37..39]), (ITEM_TASK, &(len as u16).to_be_bytes()[..]));
    let f = &p[39..];
    assert_eq!(&f[..8], &12u64.to_be_bytes(), "task_id");
    assert_eq!(&f[8..12], &3u32.to_be_bytes(), "rev");
    assert_eq!(&f[12..20], &1_762_913_100_000_000i64.to_be_bytes(), "rev_us");
    assert_eq!(
        (f[20], f[21], f[22]),
        (0b1_1000, 1, Market::CnA.as_u8()),
        "changed mask goals+deadline, substantive, market"
    );
    assert_eq!(&f[23..30], b"\x06600519");
    let at = 30 + 1 + name;
    assert_eq!(usize::from(f[30]), name);
    assert_eq!(&f[at..at + 3], b"CNY");
    let g = &f[at + 3..];
    assert_eq!(&g[..4], &20261115u32.to_be_bytes(), "deadline");
    assert_eq!(&g[4..8], &20261113u32.to_be_bytes(), "last trading day");
    assert_eq!(g[8], 0, "status in_progress");
    assert_eq!(&g[9..13], &3u32.to_be_bytes(), "status_rev");
    assert_eq!(&g[13..17], &20261112u32.to_be_bytes(), "judged_from");
    assert_eq!(&g[17..25], &1_762_826_520_000_000i64.to_be_bytes(), "assigned_us");
    assert_eq!(&g[25..33], &0i64.to_be_bytes(), "no ended_us");
    assert_eq!(&g[33..42], b"\x08mgr_a001");
    // Goals: mask, qty ≥ 20000, value ≥ 30,000,000, cost ≤ 1650.00.
    let goals = &g[42..42 + GOALS_LEN];
    assert_eq!(goals[0], 0b111);
    assert_eq!((goals[1], &goals[2..10]), (1, &20_000i64.to_be_bytes()[..]));
    assert_eq!((goals[10], &goals[11..27]), (1, &amt("30000000").0.to_be_bytes()[..]));
    assert_eq!(
        (goals[27], &goals[28..36], goals[36]),
        (2, &165_000i64.to_be_bytes()[..], 2)
    );
    // Eval: day, rev, at_us, basis, status, late, cost_exact, figures, checks.
    let e = &g[42 + GOALS_LEN..42 + GOALS_LEN + EVAL_LEN];
    assert_eq!(&e[..4], &20261112u32.to_be_bytes());
    assert_eq!(&e[4..8], &2u32.to_be_bytes());
    assert_eq!(&e[8..16], &1_762_905_604_000_000i64.to_be_bytes());
    assert_eq!(&e[16..20], &[1, 0, 0, 1], "day_open, in_progress, on time, exact cost");
    assert_eq!(&e[20..28], &12_000i64.to_be_bytes());
    assert_eq!((e[28], &e[29..45]), (1, &amt("20400000").0.to_be_bytes()[..]), "value");
    assert_eq!(
        &e[45..55],
        &[1, 0, 0, 0, 0, 0x61, 0x2e, 0x0b, 0x4c, 6],
        "avg_cost 1630.407500"
    );
    assert_eq!(&e[55..65], &[1, 0, 0, 0, 0, 0, 0x02, 0x98, 0x10, 2], "mark 1700.00");
    assert_eq!(e[65], MarkKind::Close.as_u8());
    assert_eq!(&e[66..74], &1_762_844_400_000_000i64.to_be_bytes());
    assert_eq!(&e[74..77], &[0b111, 0b100, 0b111], "checked, met, with a difference");
    assert_eq!(&e[77..85], &8_000i64.to_be_bytes());
    assert_eq!(&e[85..101], &amt("9600000").0.to_be_bytes());
    assert_eq!(&e[101..110], &[0, 0, 0, 0, 0x01, 0x2a, 0xf5, 0x34, 6], "19.592500");
    // Note last.
    let n = &g[42 + GOALS_LEN + EVAL_LEN..];
    assert_eq!(
        (&n[..2], &n[2..]),
        (&(note as u16).to_be_bytes()[..], "分三天建仓，避开午盘".as_bytes())
    );
    assert_eq!(p.len(), 13 + 3 + 20 + 3 + len);
    // A previous-goals item: task_id, rev, deadline, goals.
    let mut out = Vec::new();
    TasksItem::Prev {
        task_id: 12,
        prev: entry().prev.unwrap(),
    }
    .encode(&mut out)
    .unwrap();
    assert_eq!((out[0], &out[1..3]), (ITEM_PREV, &53u16.to_be_bytes()[..]));
    assert_eq!(
        &out[3..19],
        &[0, 0, 0, 0, 0, 0, 0, 12, 0, 0, 0, 2, 0x01, 0x35, 0x28, 0xf9]
    );
    assert_eq!((out[19], out[20]), (GoalKind::Qty.bit(), 1));
}

#[test]
fn a_task_without_a_judgement_carries_zero_eval_fields() {
    let e = TaskEntry {
        last_eval: None,
        ..entry_plain()
    };
    let mut out = Vec::new();
    TasksItem::Task(Box::new(e.clone())).encode(&mut out).unwrap();
    let eval_at = ITEM_PREFIX_LEN + TASK_FIXED_LEN - EVAL_LEN - 2 + 6 + 8;
    assert_eq!(&out[eval_at..eval_at + EVAL_LEN], &[0u8; EVAL_LEN][..]);
    let back = TasksItem::decode(&mut Reader::new(&out), 1).unwrap();
    assert_eq!(back, TasksItem::Task(Box::new(e)));
}

#[test]
fn readers_skip_unknown_task_items_and_trailing_fields() {
    let mut body = Vec::new();
    TasksItem::Header(tasks().header).encode(&mut body).unwrap();
    body.extend_from_slice(&[9, 0, 4, 1, 2, 3, 4]);
    let mut task = Vec::new();
    TasksItem::Task(Box::new(entry_plain())).encode(&mut task).unwrap();
    let len = u16::from_be_bytes([task[1], task[2]]) + 2;
    task[1..3].copy_from_slice(&len.to_be_bytes());
    task.extend_from_slice(&[0xAB, 0xCD]);
    body.extend_from_slice(&task);
    let mut payload = Vec::new();
    payload.extend_from_slice(&5u32.to_be_bytes());
    payload.extend_from_slice(&[10, 1, 0, 0]);
    payload.extend_from_slice(&3u32.to_be_bytes());
    payload.push(AMOUNT_SCALE);
    payload.extend_from_slice(&body);
    let Downstream::QueryResponse(r) = Downstream::decode(MsgType::QueryResponse.as_u8(), &payload).unwrap() else {
        panic!("not a query response")
    };
    let QueryBody::Tasks(items) = r.body else {
        panic!("not tasks")
    };
    assert_eq!(
        items,
        vec![
            TasksItem::Header(tasks().header),
            TasksItem::Task(Box::new(entry_plain()))
        ]
    );
    assert!(
        TasksItem::decode(&mut Reader::new(&[9, 0, 0]), 1).is_err(),
        "one item of an unknown kind"
    );
    let mut short = Vec::new();
    TasksItem::Header(tasks().header).encode(&mut short).unwrap();
    short[2] -= 1;
    short.pop();
    assert!(matches!(
        TasksItem::decode(&mut Reader::new(&short), 1),
        Err(WireError::Truncated { .. })
    ));
}

#[test]
fn malformed_task_items_are_errors() {
    let mut item = Vec::new();
    TasksItem::Task(Box::new(entry())).encode(&mut item).unwrap();
    let decode = |b: &[u8]| TasksItem::decode(&mut Reader::new(b), 1);
    assert!(decode(&item).is_ok());
    let name = "贵州茅台".len();
    let base = ITEM_PREFIX_LEN + 30 + 1 + name + 3;
    let goals = base + 42;
    let eval = goals + GOALS_LEN;
    for (offset, value, what) in [
        (ITEM_PREFIX_LEN + 21, 2, "substantive"),
        (ITEM_PREFIX_LEN + 22, 9, "market"),
        (base + 8, 3, "status"),
        (goals + 1, 0, "qty cmp of a set goal"),
        (goals + 27, 3, "cost cmp"),
        (eval + 16, 2, "basis"),
        (eval + 17, 7, "eval status"),
        (eval + 18, 2, "late"),
        (eval + 28, 2, "has_value"),
        (eval + 45, 2, "avg_cost presence"),
        (eval + 65, 9, "mark kind"),
    ] {
        let mut bad = item.clone();
        bad[offset] = value;
        assert!(decode(&bad).is_err(), "{what}");
    }
    let mut bad = item.clone();
    bad[base..base + 4].copy_from_slice(&20261131u32.to_be_bytes());
    assert!(decode(&bad).is_err(), "deadline not a date");
    let mut bad = item.clone();
    bad[base + 13..base + 17].copy_from_slice(&0u32.to_be_bytes());
    assert!(decode(&bad).is_err(), "judged_from is required");
    // A goal outside the mask ignores its fields.
    let mut no_value = item.clone();
    no_value[goals] = 0b101;
    let TasksItem::Task(t) = decode(&no_value).unwrap() else {
        panic!("not a task")
    };
    assert_eq!(
        (t.goals.value, t.goals.qty.is_some(), t.goals.avg_cost.is_some()),
        (None, true, true)
    );
    // Smaller amount scales are rescaled.
    let resp = QueryResponse {
        request_id: 3,
        is_last: true,
        status: 0,
        body: QueryBody::Tasks(vec![TasksItem::Task(Box::new(entry_plain()))]),
    };
    let mut payload = Downstream::QueryResponse(resp).encode_payload().unwrap();
    payload[12] = 2;
    assert!(Downstream::decode(MsgType::QueryResponse.as_u8(), &payload).is_ok());
    payload[12] = AMOUNT_SCALE + 1;
    assert!(Downstream::decode(MsgType::QueryResponse.as_u8(), &payload).is_err());
}

#[test]
fn smaller_amount_scales_are_rescaled_in_tasks() {
    let resp = QueryResponse {
        request_id: 3,
        is_last: true,
        status: 0,
        body: QueryBody::Tasks(vec![TasksItem::Task(Box::new(TaskEntry { prev: None, ..entry() }))]),
    };
    let mut payload = Downstream::QueryResponse(resp).encode_payload().unwrap();
    payload[12] = 2;
    let Downstream::QueryResponse(back) = Downstream::decode(MsgType::QueryResponse.as_u8(), &payload).unwrap() else {
        panic!("not a query response")
    };
    let QueryBody::Tasks(items) = back.body else {
        panic!("not tasks")
    };
    let TasksItem::Task(t) = &items[0] else {
        panic!("not a task")
    };
    assert_eq!(t.goals.value.unwrap().value, Amount(amt("30000000").0 * 100_000_000));
    assert_eq!(t.goals.qty.unwrap().value, 20_000, "quantities are not amounts");
}

#[test]
fn large_task_lists_span_frames_and_assemble() {
    let mut big = tasks();
    big.entries = (0..300)
        .map(|i| TaskEntry {
            task_id: 100 + i,
            ..entry()
        })
        .collect();
    let parts = big.clone().answer(30);
    assert!(parts.len() > 1, "{} parts", parts.len());
    let mut items = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        assert_eq!(p.is_last, i + 1 == parts.len());
        let frame = Downstream::QueryResponse(p.clone()).to_frame().unwrap();
        assert!(frame.len() <= MAX_FRAME_LEN + 4, "{}", frame.len());
        let QueryBody::Tasks(v) = round_trip(p).body else {
            panic!("not tasks")
        };
        items.extend(v);
    }
    assert!(matches!(items[0], TasksItem::Header(_)), "the header comes first");
    assert_eq!(Tasks::from_items(items).unwrap(), big);
    const { assert!(ANSWER_ITEMS_MAX > TASK_FIXED_LEN + 1024) };
    assert_eq!(
        split_answer(30, big.clone().into_items(), QueryBody::Tasks),
        big.answer(30)
    );
}

#[test]
fn task_lists_need_one_header_and_known_tasks() {
    let items = tasks().into_items();
    assert!(Tasks::from_items(items[1..].to_vec()).is_err(), "no header");
    let mut two = items.clone();
    two.push(TasksItem::Header(TasksHeader::default()));
    assert!(Tasks::from_items(two).is_err());
    let orphan = vec![
        TasksItem::Header(TasksHeader::default()),
        TasksItem::Prev {
            task_id: 99,
            prev: entry().prev.unwrap(),
        },
    ];
    assert!(
        Tasks::from_items(orphan).is_err(),
        "previous goals of a task not in the answer"
    );
    let mut reversed = items;
    reversed.reverse();
    assert_eq!(
        Tasks::from_items(reversed)
            .unwrap()
            .entry(12)
            .and_then(|e| e.prev.as_ref())
            .map(|p| p.rev),
        Some(2),
        "any order"
    );
}

// ========== Notification kind 7 ==========

#[test]
fn task_change_notifications_name_the_generation_and_tasks() {
    let c = TaskChanged {
        generation: 1234,
        ids: vec![12, 15],
    };
    assert_eq!(c.text(), "tasks changed generation=1234 ids=12,15");
    let n = c.notification(1_762_905_610_000);
    assert_eq!((n.kind, n.market, n.ts_ms), (7, None, 1_762_905_610_000));
    assert_eq!(NotificationKind::from_u16(n.kind), Some(NotificationKind::TaskChanged));
    let frame = Downstream::Notification(n.clone()).to_frame().unwrap();
    let (raw, _) = decode_frame(&frame).unwrap().unwrap();
    assert_eq!(Downstream::from_raw(&raw).unwrap(), Downstream::Notification(n.clone()));
    assert_eq!(TaskChanged::parse(&n.text), Some(c));
    assert_eq!(
        TaskChanged::parse("tasks changed ids=3 generation=9 shards=4"),
        Some(TaskChanged {
            generation: 9,
            ids: vec![3]
        })
    );
    let none = TaskChanged {
        generation: 9,
        ids: vec![],
    };
    assert_eq!(none.text(), "tasks changed generation=9 ids=");
    assert_eq!(TaskChanged::parse(&none.text()), Some(none.clone()));
    assert_eq!(TaskChanged::parse("tasks changed generation=9"), Some(none));
    for bad in [
        "risk plan changed day=2026-11-10 version=8",
        "tasks changed",
        "tasks changed ids=1",
        "tasks changed generation=x",
        "tasks changed generation=1 ids=1,x",
    ] {
        assert_eq!(TaskChanged::parse(bad), None, "{bad}");
    }
}
