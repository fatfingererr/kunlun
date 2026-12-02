//! The evaluation with a fake kunlun-position and the clock's times as arguments: due
//! assignments, judgements, the write, retries, the schedule.

use std::sync::Mutex;

use kunlun_common::manager::model::TaskEvalRow;
use kunlun_common::manager::ops::TaskUpdate;
use kunlun_common::task::{TaskState, TaskStatus};
use serde_json::Value;

use super::*;
use crate::manager::ops::task::{create_prepare, update_prepare};
use crate::tasks::book::{TaskBook, TaskHead, T_TASK, T_TASK_ACCOUNT};
use crate::tasks::testkit::*;

const SH: Tz = chrono_tz::Asia::Shanghai;

/// UTC microseconds of `day` `h:m:s` in Shanghai.
fn sh(d: &str, h: u32, m: u32, s: u32) -> i64 {
    instant_of(SH, day(d), NaiveTime::from_hms_opt(h, m, s).unwrap()).unwrap()
}

/// What the fake answers per symbol: rows, an error, or a delay.
#[derive(Default)]
struct Fake {
    answers: Mutex<BTreeMap<String, Result<SymbolRead, String>>>,
    slow: Mutex<BTreeSet<String>>,
    asked: Mutex<Vec<String>>,
}

impl Fake {
    fn set(&self, symbol: &str, rows: &[(&str, SymbolRow)]) {
        let read = SymbolRead {
            as_of_us: 77,
            rows: rows.iter().map(|(a, r)| (acct(a), r.clone())).collect(),
        };
        self.answers.lock().unwrap().insert(symbol.into(), Ok(read));
    }
}

impl SymbolSource for Fake {
    fn read<'a>(
        &'a self,
        fund: &'a str,
        _market: Market,
        symbol: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<SymbolRead, String>> + Send + 'a>> {
        Box::pin(async move {
            self.asked.lock().unwrap().push(format!("{fund}/{symbol}"));
            if self.slow.lock().unwrap().contains(symbol) {
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            self.answers
                .lock()
                .unwrap()
                .get(symbol)
                .cloned()
                .unwrap_or_else(|| Err("not connected".into()))
        })
    }
}

/// A day-open row: `q_open` at `prev_close`, the opening lots costing `carry_cost`.
fn row(q_open: i64, prev_close: &str, carry_cost: &str) -> SymbolRow {
    SymbolRow {
        qty: q_open,
        q_open,
        prev_close: Some(prev_close.parse().unwrap()),
        carry_qty: q_open,
        carry_cost: carry_cost.parse().unwrap(),
        mark_kind: MarkKind::Close,
        mark_ts_us: 5,
        trading_day: Some(20261112),
        fifo_rev: Some(0),
        ..SymbolRow::default()
    }
}

/// A state with task 1 (`600519`, qty ≥ 20000, deadline 2026-11-15, A1 and A2) created on
/// 2026-11-11.
fn with_task() -> State {
    let mut state = state();
    let p = run(
        &state,
        create_prepare(
            write_env("2026-11-11"),
            new_task("600519", qty_goal(20_000), "2026-11-15", &[A1, A2]),
        ),
        sh("2026-11-11", 10, 0, 0),
    )
    .unwrap();
    apply(&mut state, &p, sh("2026-11-11", 10, 0, 0));
    state
}

/// Reads and writes the evaluation of `d` with `fake`; returns the write set (when anything
/// was written) and the failed groups.
async fn evaluate_day(
    state: &mut State,
    fake: &Arc<Fake>,
    d: &str,
) -> (
    Option<kunlun_common::system_store::WriteSet>,
    BTreeMap<GroupKey, String>,
) {
    let groups = due_groups(state, day(d), None);
    let reads = read_groups(fake.clone(), groups, day(d), Duration::from_millis(200), MAX_QUERIES).await;
    let judged: Vec<Judged> = reads.judged.into_values().flatten().collect();
    let now = sh(d, 8, 0, 1);
    let p = run(
        state,
        eval_prepare("B001".into(), day(d), format!("{d}#1"), false, judged),
        now,
    )
    .unwrap();
    let ws = (!p.is_unchanged()).then(|| apply(state, &p, now));
    (ws, reads.failed)
}

fn eval_rows(ws: &kunlun_common::system_store::WriteSet) -> Vec<TaskEvalRow> {
    ws.inserts[T_TASK_EVAL]
        .iter()
        .map(|r| {
            assert_eq!(r["final"].as_bool(), Some(r["status_after"] != "in_progress"));
            let mut r = r.clone();
            r.remove("final");
            serde_json::from_value(Value::Object(r)).unwrap()
        })
        .collect()
}

fn status(state: &State, a: &str) -> TaskStatus {
    state.tasks().get(1).unwrap().assignments[&acct(a)].state.status
}

#[tokio::test]
async fn a_run_judges_each_due_assignment_once_from_the_day_open_figures() {
    let mut state = with_task();
    let fake = Arc::new(Fake::default());
    assert!(
        due_groups(&state, day("2026-11-11"), None).is_empty(),
        "the day of the creation is not judged"
    );
    fake.set("600519", &[(A1, row(12_000, "1700.00", "19564890"))]);
    let (ws, failed) = evaluate_day(&mut state, &fake, "2026-11-12").await;
    assert!(failed.is_empty());
    let ws = ws.unwrap();
    let rows = eval_rows(&ws);
    assert_eq!(rows.len(), 2);
    let a1 = rows.iter().find(|r| r.full_account == acct(A1)).unwrap();
    assert_eq!(
        (
            a1.eval_day,
            a1.close_day,
            a1.rev,
            a1.status_before,
            a1.status_after,
            a1.cost_exact,
            a1.late
        ),
        (
            day("2026-11-12"),
            day("2026-11-11"),
            1,
            TaskStatus::InProgress,
            TaskStatus::InProgress,
            true,
            false
        )
    );
    assert_eq!(
        (a1.figures.qty, a1.figures.value, a1.figures.avg_cost),
        (
            12_000,
            Some("20400000".parse().unwrap()),
            Some("1630.407500".parse().unwrap())
        )
    );
    assert_eq!(
        (
            a1.figures.day_open.q_open,
            a1.figures.as_of_us,
            a1.figures.goals.qty.map(|c| (c.diff, c.met))
        ),
        (12_000, 77, Some((Some(8_000), false)))
    );
    assert_eq!(
        (a1.goals.clone(), a1.deadline, a1.run_id.as_str()),
        (qty_goal(20_000), day("2026-11-15"), "2026-11-12#1")
    );
    let a2 = rows.iter().find(|r| r.full_account == acct(A2)).unwrap();
    assert_eq!((a2.figures.qty, a2.figures.avg_cost), (0, None), "no row: flat");
    assert!(!ws.upserts.contains_key(T_TASK), "the task stays open");
    let t = state.tasks().get(1).unwrap();
    let e = t.assignments[&acct(A1)].last_eval.clone().unwrap();
    assert_eq!(
        (e.day, e.rev, e.mark.map(|m| m.to_string()), e.mark_kind, e.mark_ts_us),
        (day("2026-11-12"), 1, Some("1700.00".into()), MarkKind::PrevClose, 5)
    );

    // The same day again, also after a restart (the book read back from its rows): nothing due.
    assert!(due_groups(&state, day("2026-11-12"), None).is_empty());
    let heads = vec![TaskHead::from_row(&t.head.to_row()).unwrap()];
    let assignments = t
        .assignments
        .values()
        .map(|a| TaskAssignment::from_row(&a.to_row(1)).unwrap())
        .collect();
    let reloaded = State::default().with_tasks(TaskBook::from_records(heads, assignments).unwrap());
    assert!(
        due_groups(&reloaded, day("2026-11-12"), None).is_empty(),
        "no repeat after a restart"
    );
    let (ws, _) = evaluate_day(&mut state, &fake, "2026-11-12").await;
    assert!(ws.is_none());

    // The next day: A1 reached the goal (final), A2 did not yet.
    fake.set("600519", &[(A1, row(20_000, "1710.00", "33088270"))]);
    let (ws, _) = evaluate_day(&mut state, &fake, "2026-11-13").await;
    let rows = eval_rows(&ws.unwrap());
    assert_eq!(rows.len(), 2);
    assert_eq!(
        (status(&state, A1), status(&state, A2)),
        (TaskStatus::Achieved, TaskStatus::InProgress)
    );
    assert!(state.tasks().get(1).unwrap().assignments[&acct(A1)].ended_us.is_some());
    assert_eq!(
        due_groups(&state, day("2026-11-14"), None)
            .values()
            .map(Vec::len)
            .sum::<usize>(),
        1,
        "a final assignment is no longer judged"
    );
}

#[tokio::test]
async fn weekends_are_judged_and_the_day_after_the_deadline_is_final() {
    let mut state = with_task();
    let fake = Arc::new(Fake::default());
    fake.set("600519", &[(A1, row(20_000, "1605.00", "36289070"))]);
    for d in ["2026-11-12", "2026-11-13", "2026-11-14", "2026-11-15"] {
        let (ws, _) = evaluate_day(&mut state, &fake, d).await;
        assert!(ws.is_some(), "{d} is judged");
    }
    assert_eq!(
        (status(&state, A1), status(&state, A2)),
        (TaskStatus::Achieved, TaskStatus::InProgress),
        "the deadline Sunday itself is not final"
    );
    let (ws, _) = evaluate_day(&mut state, &fake, "2026-11-16").await;
    let ws = ws.unwrap();
    let rows = eval_rows(&ws);
    assert_eq!(
        rows.iter()
            .map(|r| (r.full_account, r.status_after, r.close_day))
            .collect::<Vec<_>>(),
        [(acct(A2), TaskStatus::Missed, day("2026-11-15"))]
    );
    assert_eq!(ws.upserts[T_TASK].len(), 1, "every assignment final: the task closes");
    assert_eq!(ws.upserts[T_TASK_ACCOUNT].len(), 1);
    let t = state.tasks().get(1).unwrap();
    assert_eq!(
        (t.head.state, t.head.closed_us.is_some(), t.head.updated_by),
        (TaskState::Closed, true, Some(2)),
        "the user of the newest revision stays"
    );
    assert!(due_groups(&state, day("2026-11-17"), None).is_empty());
}

#[tokio::test]
async fn a_revision_between_reading_and_writing_skips_the_judgement_and_later_ones_use_it() {
    let mut state = with_task();
    let fake = Arc::new(Fake::default());
    fake.set("600519", &[(A1, row(20_000, "1700.00", "34000000"))]);
    let groups = due_groups(&state, day("2026-11-12"), None);
    let reads = read_groups(fake.clone(), groups, day("2026-11-12"), Duration::from_millis(200), 4).await;
    // A substantive change lands before the write.
    let up = TaskUpdate {
        task_id: 1,
        rev: 1,
        market: None,
        symbol: None,
        symbol_name: None,
        goals: Some(qty_goal(30_000)),
        deadline: None,
        note: None,
        add_accounts: vec![],
        remove_accounts: vec![],
        reason: None,
    };
    let p = run(
        &state,
        update_prepare(write_env("2026-11-12"), up),
        sh("2026-11-12", 8, 0, 0),
    )
    .unwrap();
    apply(&mut state, &p, sh("2026-11-12", 8, 0, 0));
    let judged: Vec<Judged> = reads.judged.into_values().flatten().collect();
    let p = run(
        &state,
        eval_prepare("B001".into(), day("2026-11-12"), "2026-11-12#1".into(), false, judged),
        sh("2026-11-12", 8, 0, 1),
    )
    .unwrap();
    assert!(p.is_unchanged(), "judged under revision 1, the status revision is 2");
    assert_eq!(p.result["skipped"], 2);
    assert!(
        due_groups(&state, day("2026-11-12"), None).is_empty(),
        "judged from the day of the change"
    );
    let (ws, _) = evaluate_day(&mut state, &fake, "2026-11-13").await;
    let rows = eval_rows(&ws.unwrap());
    let a1 = rows.iter().find(|r| r.full_account == acct(A1)).unwrap();
    assert_eq!(
        (a1.rev, a1.goals.clone(), a1.status_after),
        (2, qty_goal(30_000), TaskStatus::InProgress),
        "the record carries the revision applied"
    );
}

#[tokio::test]
async fn groups_without_an_answer_in_time_fail_alone() {
    let mut state = with_task();
    let p = run(
        &state,
        create_prepare(
            write_env("2026-11-11"),
            new_task("000001", qty_goal(100), "2026-11-15", &[A1]),
        ),
        sh("2026-11-11", 10, 0, 0),
    )
    .unwrap();
    apply(&mut state, &p, sh("2026-11-11", 10, 0, 0));
    let p = run(
        &state,
        create_prepare(
            write_env("2026-11-11"),
            new_task("000002", qty_goal(100), "2026-11-15", &[A1]),
        ),
        sh("2026-11-11", 10, 0, 0),
    )
    .unwrap();
    apply(&mut state, &p, sh("2026-11-11", 10, 0, 0));
    let fake = Arc::new(Fake::default());
    fake.set("600519", &[]);
    fake.set("000002", &[]);
    fake.slow.lock().unwrap().insert("000002".into());
    let began = std::time::Instant::now();
    let (ws, failed) = evaluate_day(&mut state, &fake, "2026-11-12").await;
    assert!(began.elapsed() < Duration::from_secs(2), "{:?}", began.elapsed());
    assert_eq!(eval_rows(&ws.unwrap()).len(), 2, "the group that answered is written");
    let failed: BTreeMap<String, String> = failed.into_iter().map(|(k, v)| (k.symbol, v)).collect();
    assert_eq!(failed.keys().cloned().collect::<Vec<_>>(), ["000001", "000002"]);
    assert_eq!(failed["000001"], "not connected");
    assert!(failed["000002"].contains("no answer within"), "{}", failed["000002"]);
    // The retry reads only the failed groups.
    fake.set("000001", &[]);
    let only: BTreeSet<GroupKey> = due_groups(&state, day("2026-11-12"), None).into_keys().collect();
    assert_eq!(
        only.iter().map(|k| k.symbol.as_str()).collect::<Vec<_>>(),
        ["000001", "000002"]
    );
    fake.asked.lock().unwrap().clear();
    let groups = due_groups(
        &state,
        day("2026-11-12"),
        Some(&only.iter().filter(|k| k.symbol == "000001").cloned().collect()),
    );
    let reads = read_groups(fake.clone(), groups, day("2026-11-12"), Duration::from_millis(200), 1).await;
    assert_eq!(
        (
            reads.judged.len(),
            reads.failed.len(),
            fake.asked.lock().unwrap().clone()
        ),
        (1, 0, vec!["B001/000001".to_string()])
    );
}

#[test]
fn the_schedule_runs_every_day_retries_and_gives_up_at_the_day_end() {
    let at = NaiveTime::from_hms_opt(8, 0, 0).unwrap();
    let g = GroupKey {
        fund: "B001".into(),
        market: Market::CnA,
        symbol: "600519".into(),
    };
    let mut runs = Runs::new(SH, at, true, Duration::from_secs(60), sh("2026-11-12", 7, 0, 0));
    assert_eq!(runs.next(sh("2026-11-12", 7, 59, 59)), Step::Idle);
    assert_eq!(
        runs.next_slot(sh("2026-11-12", 7, 59, 59)),
        Some(sh("2026-11-12", 8, 0, 0))
    );
    let d12 = day("2026-11-12");
    assert_eq!(
        runs.next(sh("2026-11-12", 8, 0, 0)),
        Step::Run {
            day: d12,
            slot_us: sh("2026-11-12", 8, 0, 0),
            groups: None
        }
    );
    assert_eq!(runs.attempt(d12), 1);
    runs.record(d12, BTreeSet::from([g.clone()]), sh("2026-11-12", 8, 0, 5));
    assert_eq!(
        runs.next(sh("2026-11-12", 8, 0, 30)),
        Step::Idle,
        "the retry waits retry_ms"
    );
    assert_eq!(
        runs.next(sh("2026-11-12", 8, 1, 5)),
        Step::Run {
            day: d12,
            slot_us: sh("2026-11-12", 8, 0, 0),
            groups: Some(BTreeSet::from([g.clone()]))
        }
    );
    assert_eq!(runs.attempt(d12), 2);
    runs.record(d12, BTreeSet::from([g.clone()]), sh("2026-11-12", 8, 1, 6));
    // The day ends with the group not done: given up, then the next day runs as usual.
    assert_eq!(
        runs.next(sh("2026-11-13", 0, 0, 1)),
        Step::GiveUp {
            day: d12,
            groups: BTreeSet::from([g.clone()])
        }
    );
    assert_eq!(runs.next(sh("2026-11-13", 7, 0, 0)), Step::Idle);
    let d13 = day("2026-11-13");
    assert!(matches!(runs.next(sh("2026-11-13", 8, 0, 0)), Step::Run { day, groups: None, .. } if day == d13));
    assert_eq!(runs.attempt(d13), 1);
    runs.record(d13, BTreeSet::new(), sh("2026-11-13", 8, 0, 2));
    assert_eq!(runs.next(sh("2026-11-13", 9, 0, 0)), Step::Idle, "done for the day");
    // Saturday is a day like any other.
    assert!(
        matches!(runs.next(sh("2026-11-14", 8, 0, 0)), Step::Run { day, .. } if day == day_of(SH, sh("2026-11-14", 8, 0, 0)).unwrap())
    );
    // An older run recorded late changes nothing.
    runs.record(d13, BTreeSet::from([g.clone()]), sh("2026-11-14", 8, 0, 1));
    runs.record(day("2026-11-14"), BTreeSet::new(), sh("2026-11-14", 8, 0, 2));
    runs.record(d13, BTreeSet::from([g.clone()]), sh("2026-11-14", 8, 0, 3));
    assert!(runs.pending().1.is_empty());

    // Started after the slot: caught up (late) with catchup_on_start, skipped without.
    let mut late = Runs::new(SH, at, true, Duration::from_secs(60), sh("2026-11-12", 10, 0, 0));
    assert!(matches!(late.next(sh("2026-11-12", 10, 0, 1)), Step::Run { day, .. } if day == d12));
    let mut skip = Runs::new(SH, at, false, Duration::from_secs(60), sh("2026-11-12", 10, 0, 0));
    assert_eq!(skip.next(sh("2026-11-12", 10, 0, 1)), Step::Idle);
    assert_eq!(skip.next(sh("2026-11-12", 23, 0, 0)), Step::Idle);
    assert!(matches!(skip.next(sh("2026-11-13", 8, 0, 0)), Step::Run { day, .. } if day == d13));
}
