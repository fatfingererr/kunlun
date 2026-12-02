//! Tasks (任务) of the funds: what a manager asks accounts of one fund to reach in one symbol by
//! a deadline, recorded and judged by kunlun-system.
//!
//! ```text
//! manager-app ─K24 task.*─► manager::ops::task ─► Store::write: task, task_account (whole rows),
//!                                                 one task_revision row (the full content), audit_log
//!                                └─ Notice::Task ─► directory: one `task` publication (trading view
//!                                                   only) per [tasks] publish_merge_ms
//!                                                 ─► sessions of the fund: task.changed
//! daily at [tasks] evaluate_at ─► evaluator: K27 day-open figures per (fund, market, symbol)
//!                                 ─► task_eval rows, task_account rows ─► task.changed (evaluated)
//!                                                                       ─► `task` publication
//! account.close / fund closed ─► the account's or fund's assignments removed (op = system)
//! ```
//!
//! | Module | Contents |
//! |---|---|
//! | [`clock`] | the tasks' time source ([`Clock`]): system, file ([`clock::CLOCK_FILE_VAR`]) or injected |
//! | [`book`] | the tasks in memory, their rows, the revision rows, the removals kunlun-system makes |
//! | [`view`] | `TaskView`, `TaskSummary`, the `tasks` of the `trading` entries, the last trading day |
//! | [`evaluator`] | the daily evaluation and its schedule |
//!
//! [`Tasks`] runs the schedule ([`Tasks::spawn`]), answers `/admin/tasks` and runs an evaluation
//! on request (`POST /admin/tasks/evaluate`). It exists with `[tasks] enabled` (which needs the
//! store, the directory and `[position_query]`); without it every `task.*` operation answers
//! E4004 `not_available` and no publication carries `tasks`.
//!
//! Log events: `system.tasks: start|eval.run|eval.group.failed|eval.gave_up|eval.skipped|calendar.read|calendar.failed|view.truncated|stop`.

// `ManagerError` is the error JSON of the manager protocol (about 180 bytes). It is built only
// when a request fails and is moved into the answer, so functions return it by value.
#![allow(clippy::result_large_err)]

pub mod book;
pub mod clock;
pub mod evaluator;
pub mod view;

#[cfg(test)]
pub(crate) mod testkit;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::NaiveTime;
use chrono_tz::Tz;
use kunlun_common::manager::event::{TaskChangeCause, TaskChangedEvent};
use kunlun_common::manager::model::StoreMode;
use kunlun_common::market::Market;
use kunlun_common::task::{TaskDay, TaskState, TaskStatus};
use serde::Serialize;
use tokio::sync::{broadcast, watch, Mutex as AsyncMutex};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::config::SystemConfig;
use crate::metrics::SystemMetrics;
use crate::position_link::PositionLink;
use crate::quote_link::QuoteLink;
use crate::store::{Caller, Notice, Store};
pub use book::{TaskBook, TaskNotice, TaskWrite};
pub use clock::Clock;
use evaluator::{GroupKey, Runs, Step, SymbolSource};
pub use view::{TaskCalendar, TaskPublish};

/// Period of the schedule's checks.
const TICK: Duration = Duration::from_millis(200);
/// Interval of the holiday reads from kunlun-quote.
const CALENDAR_EVERY: Duration = Duration::from_secs(3600);

/// Settings of `[tasks]` the service runs with.
#[derive(Debug, Clone)]
pub struct TaskOptions {
    /// Time zone of the days (`[directory] timezone`).
    pub tz: Tz,
    /// Evaluation time.
    pub evaluate_at: NaiveTime,
    /// Evaluate the day at start when its slot passed.
    pub catchup_on_start: bool,
    /// Interval of the retries.
    pub retry: Duration,
    /// Most open tasks of one fund.
    pub max_open_per_fund: usize,
    /// Most accounts of one task.
    pub max_accounts_per_task: usize,
    /// Markets tasks may be created in.
    pub markets: Vec<Market>,
    /// Longest wait for one K27 read of the evaluation.
    pub query_timeout: Duration,
    /// Days a closed or removed task is listed.
    pub keep_closed_days: u32,
}

impl TaskOptions {
    /// The settings of `[tasks]`, `[directory] timezone` and `[position_query] timeout_ms`.
    pub fn from_config(cfg: &SystemConfig) -> Self {
        let t = &cfg.tasks;
        Self {
            tz: cfg.directory.timezone.parse().unwrap_or(chrono_tz::Asia::Shanghai),
            evaluate_at: t.evaluate_time(),
            catchup_on_start: t.catchup_on_start,
            retry: Duration::from_millis(t.retry_ms.max(1)),
            max_open_per_fund: t.max_open_per_fund,
            max_accounts_per_task: t.max_accounts_per_task,
            markets: t.markets.clone(),
            query_timeout: cfg.position_query.timeout() + Duration::from_secs(1),
            keep_closed_days: t.keep_closed_days,
        }
    }
}

/// One evaluation run, as `/admin/tasks` shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RunReport {
    /// Evaluation day.
    pub day: Option<TaskDay>,
    /// Run id (`{day}#{n}`).
    pub run_id: String,
    /// Asked for through `/admin/tasks/evaluate`.
    pub manual: bool,
    /// Only the groups of an earlier run of the day.
    pub retry: bool,
    /// The clock's time at the start.
    pub started_us: i64,
    /// The clock's time at the end.
    pub finished_us: i64,
    /// Wall time of the run.
    pub elapsed_ms: u64,
    /// The rows are `late`.
    pub late: bool,
    /// Groups read.
    pub groups: usize,
    /// Assignments judged and written.
    pub written: usize,
    /// Groups not done, with why.
    pub failed: BTreeMap<String, String>,
    /// Funds told (`task.changed` evaluated).
    pub funds: Vec<String>,
}

/// What `/admin/tasks` shows besides the tasks.
#[derive(Debug, Clone, Default, Serialize)]
struct Report {
    last_run: Option<RunReport>,
    gave_up: Option<(TaskDay, Vec<String>)>,
}

/// The task service.
pub struct Tasks {
    store: Store,
    position: Option<Arc<PositionLink>>,
    source: Option<Arc<dyn SymbolSource>>,
    quote: OnceLock<Arc<QuoteLink>>,
    calendar: Arc<TaskCalendar>,
    options: TaskOptions,
    clock: Clock,
    clock_label: String,
    metrics: Arc<SystemMetrics>,
    runs: Mutex<Runs>,
    running: AsyncMutex<()>,
    report: Mutex<Report>,
}

impl std::fmt::Debug for Tasks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tasks")
            .field("options", &self.options)
            .field("clock", &self.clock_label)
            .finish_non_exhaustive()
    }
}

impl Tasks {
    /// The service over `store`, reading `position`, with the holidays of `calendar` and the time
    /// of `clock` (described by `clock_label`).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cfg: &SystemConfig,
        store: Store,
        position: Option<Arc<PositionLink>>,
        calendar: Arc<TaskCalendar>,
        clock: Clock,
        clock_label: String,
        metrics: Arc<SystemMetrics>,
    ) -> Arc<Self> {
        let options = TaskOptions::from_config(cfg);
        let runs = Runs::new(
            options.tz,
            options.evaluate_at,
            options.catchup_on_start,
            options.retry,
            clock(),
        );
        let source = position.clone().map(|p| p as Arc<dyn SymbolSource>);
        Arc::new(Self {
            store,
            position,
            source,
            quote: OnceLock::new(),
            calendar,
            options,
            clock,
            clock_label,
            metrics,
            runs: Mutex::new(runs),
            running: AsyncMutex::new(()),
            report: Mutex::new(Report::default()),
        })
    }

    /// Reads the holidays from kunlun-quote from now on (the first link attached stays).
    pub fn attach_quote(&self, link: Arc<QuoteLink>) {
        let _ = self.quote.set(link);
    }

    /// The store.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// The link to kunlun-position.
    pub fn position(&self) -> Option<&Arc<PositionLink>> {
        self.position.as_ref()
    }

    /// The holidays.
    pub fn calendar(&self) -> &Arc<TaskCalendar> {
        &self.calendar
    }

    /// The settings.
    pub fn options(&self) -> &TaskOptions {
        &self.options
    }

    /// The clock's time.
    pub fn now_us(&self) -> i64 {
        (self.clock)()
    }

    /// Today by the clock.
    pub fn today(&self) -> TaskDay {
        clock::day_of(self.options.tz, self.now_us())
            .or_else(|| TaskDay::from_yyyymmdd(19_700_101))
            .expect("1970-01-01 is a valid day")
    }

    fn store_ready(&self) -> bool {
        self.store.mode().mode == StoreMode::Normal && self.store.bootstrapped()
    }

    fn runs(&self) -> std::sync::MutexGuard<'_, Runs> {
        self.runs.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn report(&self) -> std::sync::MutexGuard<'_, Report> {
        self.report.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Evaluates `day` now (only the groups of `only` when given): reads, judges, writes, tells
    /// the funds' sessions and the directory. Runs one at a time.
    pub async fn evaluate(&self, day: TaskDay, only: Option<BTreeSet<GroupKey>>, manual: bool) -> RunReport {
        let _running = self.running.lock().await;
        let started = Instant::now();
        let started_us = self.now_us();
        let attempt = self.runs().attempt(day);
        let run_id = format!("{day}#{attempt}");
        let slot = self.runs().slot_of(day).unwrap_or(started_us);
        let late = started_us > slot.saturating_add(evaluator::ON_TIME_US);
        let groups = {
            let state = self.store.read();
            evaluator::due_groups(&state, day, only.as_ref())
        };
        let mut report = RunReport {
            day: Some(day),
            run_id: run_id.clone(),
            manual,
            retry: only.is_some(),
            started_us,
            late,
            groups: groups.len(),
            ..RunReport::default()
        };
        let reads = match &self.source {
            Some(source) => {
                evaluator::read_groups(
                    source.clone(),
                    groups,
                    day,
                    self.options.query_timeout,
                    evaluator::MAX_QUERIES,
                )
                .await
            }
            None => evaluator::GroupReads {
                judged: BTreeMap::new(),
                failed: groups
                    .into_keys()
                    .map(|k| {
                        (
                            k,
                            "kunlun-position is not read ([position_query] enabled = false)".to_string(),
                        )
                    })
                    .collect(),
            },
        };
        let mut failed: BTreeMap<GroupKey, String> = reads.failed;
        let mut funds: BTreeSet<String> = BTreeSet::new();
        for (key, judged) in reads.judged {
            let mut ok = true;
            let mut rest = judged;
            while !rest.is_empty() {
                let tail = rest.split_off(evaluator::WRITE_ROWS.min(rest.len()));
                let chunk = std::mem::replace(&mut rest, tail);
                let prepare = evaluator::eval_prepare(key.fund.clone(), day, run_id.clone(), late, chunk);
                match self
                    .store
                    .write(Caller::system(), None, evaluator::OP_EVALUATE, prepare)
                    .await
                {
                    Ok(done) => {
                        let n = done.result["rows"].as_u64().unwrap_or(0) as usize;
                        report.written += n;
                        if n > 0 {
                            funds.insert(key.fund.clone());
                        }
                    }
                    Err(e) => {
                        failed.insert(key.clone(), format!("write: {e}"));
                        ok = false;
                        break;
                    }
                }
            }
            self.metrics.task_groups.inc(if ok { "ok" } else { "failed" });
        }
        for (key, why) in &failed {
            if !why.starts_with("write") {
                self.metrics.task_groups.inc("failed");
            }
            warn!("system.tasks: eval.group.failed day={day} run={run_id} group={key} err=\"{why}\"");
        }
        for fund in &funds {
            self.store.announce(Notice::Task(TaskNotice {
                event: TaskChangedEvent {
                    task_id: 0,
                    fund: fund.clone(),
                    rev: 0,
                    cause: TaskChangeCause::Evaluated,
                    eval_day: Some(day),
                },
                op: None,
            }));
        }
        let finished_us = self.now_us();
        self.runs().record(day, failed.keys().cloned().collect(), finished_us);
        let label = match (report.groups, failed.len()) {
            (_, 0) => "ok",
            (g, f) if f >= g => "failed",
            _ => "partial",
        };
        self.metrics.task_runs.inc(label);
        report.finished_us = finished_us;
        report.elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        report.failed = failed.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
        report.funds = funds.into_iter().collect();
        info!(
            "system.tasks: eval.run day={day} run={run_id} manual={manual} groups={} written={} failed={} late={late} ms={}",
            report.groups,
            report.written,
            report.failed.len(),
            report.elapsed_ms
        );
        self.report().last_run = Some(report.clone());
        report
    }

    async fn refresh_calendar(&self) {
        let Some(link) = self.quote.get() else { return };
        match link.calendar_status().await {
            Ok(s) => {
                debug!("system.tasks: calendar.read holidays={}", s.upcoming_holidays.len());
                self.calendar.set(s.upcoming_holidays, s.as_of_us);
            }
            Err(e) => debug!("system.tasks: calendar.failed err=\"{e}\""),
        }
    }

    async fn tick(&self) {
        if !self.store_ready() {
            return;
        }
        let now = self.now_us();
        let step = self.runs().next(now);
        match step {
            Step::Idle => {}
            Step::GiveUp { day, groups } => {
                self.metrics.task_runs.inc("abandoned");
                let names: Vec<String> = groups.iter().map(ToString::to_string).collect();
                warn!("system.tasks: eval.gave_up day={day} groups={}", names.join(","));
                self.report().gave_up = Some((day, names));
            }
            Step::Run { day, groups, .. } => {
                self.evaluate(day, groups, false).await;
            }
        }
    }

    /// Starts the schedule.
    pub fn spawn(self: &Arc<Self>) -> TasksTask {
        let (stop, stop_rx) = watch::channel(false);
        let notices = self.store.notices();
        let handle = tokio::spawn(self.clone().run(notices, stop_rx));
        TasksTask { handle, stop }
    }

    async fn run(self: Arc<Self>, mut notices: broadcast::Receiver<Notice>, mut stop: watch::Receiver<bool>) {
        info!(
            "system.tasks: start evaluate_at={} timezone={} catchup_on_start={} retry.ms={} clock={}",
            self.options.evaluate_at.format("%H:%M"),
            self.options.tz.name(),
            self.options.catchup_on_start,
            self.options.retry.as_millis(),
            self.clock_label
        );
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut next_calendar = Instant::now();
        loop {
            tokio::select! {
                r = stop.changed() => {
                    if r.is_err() || *stop.borrow() {
                        break;
                    }
                }
                n = notices.recv() => match n {
                    Ok(Notice::Task(t)) => {
                        if let Some(op) = t.op {
                            self.metrics.task_revisions.inc(op.as_str());
                        }
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(n)) => warn!("system.tasks: notices.lagged n={n}"),
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                _ = tick.tick() => {
                    if Instant::now() >= next_calendar {
                        next_calendar = Instant::now() + CALENDAR_EVERY;
                        self.refresh_calendar().await;
                    }
                    self.tick().await;
                }
            }
        }
        debug!("system.tasks: stop");
    }

    /// Gauges of `/metrics`.
    pub fn gauges(&self) -> Vec<(String, i64)> {
        let state = self.store.read();
        let open = state.tasks().iter().filter(|t| t.head.state == TaskState::Open).count();
        let mut counts: Vec<(TaskStatus, i64)> = TaskStatus::ALL.iter().map(|s| (*s, 0)).collect();
        for t in state.tasks().iter().filter(|t| t.head.state != TaskState::Removed) {
            for a in t.assignments.values().filter(|a| !a.state.removed) {
                if let Some(c) = counts.iter_mut().find(|(s, _)| *s == a.state.status) {
                    c.1 += 1;
                }
            }
        }
        drop(state);
        let mut g = vec![("system_tasks_open".to_string(), i64::try_from(open).unwrap_or(i64::MAX))];
        for (s, n) in counts {
            g.push((format!("system_task_assignments{{status=\"{}\"}}", s.as_str()), n));
        }
        let report = self.report();
        let last = report.last_run.as_ref();
        g.push((
            "system_task_eval_last_day".into(),
            last.and_then(|r| r.day).map_or(0, |d| i64::from(d.yyyymmdd())),
        ));
        g.push((
            "system_task_eval_last_ms".into(),
            last.map_or(0, |r| i64::try_from(r.elapsed_ms).unwrap_or(i64::MAX)),
        ));
        g.push((
            "system_task_eval_failed_groups".into(),
            i64::try_from(self.runs().pending().1.len()).unwrap_or(i64::MAX),
        ));
        g
    }

    /// What `/admin/tasks` shows.
    pub fn admin_view(&self) -> serde_json::Value {
        let now = self.now_us();
        let today = self.today();
        let (open, assignments) = {
            let state = self.store.read();
            let cx = view::ViewCtx {
                state: &state,
                today,
                calendar: &self.calendar,
            };
            let open: Vec<_> = state
                .tasks()
                .iter()
                .filter(|t| t.head.state == TaskState::Open)
                .map(|t| view::task_summary(&cx, t))
                .collect();
            let n: usize = state
                .tasks()
                .iter()
                .filter(|t| t.head.state != TaskState::Removed)
                .map(|t| t.accounts().len())
                .sum();
            (open, n)
        };
        let runs = self.runs().clone();
        let (day, failed, next_retry) = runs.pending();
        let report = self.report().clone();
        serde_json::json!({
            "enabled": true,
            "timezone": self.options.tz.name(),
            "evaluate_at": self.options.evaluate_at.format("%H:%M").to_string(),
            "catchup_on_start": self.options.catchup_on_start,
            "retry_ms": u64::try_from(self.options.retry.as_millis()).unwrap_or(u64::MAX),
            "markets": self.options.markets,
            "clock": self.clock_label,
            "now_us": now,
            "today": today,
            "next_run_us": runs.next_slot(now),
            "current": { "day": day, "failed_groups": failed.iter().map(ToString::to_string).collect::<Vec<_>>(), "next_retry_us": next_retry },
            "last_run": report.last_run,
            "gave_up": report.gave_up.map(|(d, g)| serde_json::json!({ "day": d, "groups": g })),
            "calendar_as_of_us": self.calendar.as_of_us(),
            "assignments": assignments,
            "open_tasks": open,
        })
    }
}

/// The running schedule.
pub struct TasksTask {
    handle: JoinHandle<()>,
    stop: watch::Sender<bool>,
}

impl TasksTask {
    /// Stops it.
    pub async fn stop(self) {
        let _ = self.stop.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(5), self.handle).await;
    }
}
