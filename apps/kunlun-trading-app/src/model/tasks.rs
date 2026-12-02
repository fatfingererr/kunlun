//! The account's tasks (任务) as the tasks tab of the left panel shows them ([`crate::ui::tasks`]):
//! what the account service answers to query kind 11 ([`TaskState`]), which tasks the tab lists
//! and in which order ([`TaskState::open`], [`TaskState::closed`]), how each goal stands live
//! ([`goal_lines`]), and the notices the window adds when the list changes ([`notices`]).
//!
//! A task is read-only here: a manager sets it in the manager-app and kunlun-system judges it
//! every day at 08:00 Shanghai time. The window computes nothing the server records; the live
//! figures are its own and only say how the goals stand now.
//!
//! # Answers
//!
//! | Answer | State |
//! |---|---|
//! | a list | it replaces the last one; no failure |
//! | `4004` | the server does not provide tasks: no list, and the tab says so (not "no tasks") |
//! | another status, none within 15 s, or a status 0 without a list the SDK could read | the last list stays; the failure is named |
//!
//! # Live figures
//!
//! A goal is measured on the position of the symbol's cash trade class, as the positions tab
//! shows it ([`figures_of`]): the quantity now, the market value at the latest 5-minute bar's close
//! (else the server's price) and the position's FIFO average cost. A symbol not held is flat:
//! quantity 0, market value 0, no average cost. Quantities show in lots for A-shares, market values
//! with thousands separators and two decimals, average costs with two decimals for A-shares.
//!
//! Each goal of a card reads `目标`, `今日`, `当前`, `剩余` ([`goal_lines`]), every figure in the
//! goal's direction `d` (+1 for `≥`, −1 for `≤`) and as a percentage of the goal's size `|G|`:
//!
//! | Row | Value | Percentage |
//! |---|---|---|
//! | `今日` | `d × (today's change)`: what today's trades did toward the goal, negative when away | rounded down |
//! | `当前` | the current value `C` | `C ÷ G`, rounded down for a goal away from zero, up for one toward it |
//! | `剩余` | `d × (G − C)`: what is left; 0 or below once met | rounded up |
//!
//! Today's change is `qty − q_open` for a quantity, that many shares at the live price for a
//! market value (a move of the price alone completes nothing), and the average cost now less the
//! one today's 08:00 judgement measured at the open (none before it ran). The rounding never
//! overstates the progress, and `当前` and `剩余` always add up to the goal: `21%` and `79%` for a
//! goal away from zero (`市值 ≥ 2,500,000.00`), `300%` and `200%` for one toward it (`数量 ≤ 100`
//! holding 300 lots). A goal of 0 (`数量 ≤ 0`) has no percentages.
//!
//! The progress bar above the rows ([`GoalLine::fill`]) is full once the goal is met; before, it is
//! `C ÷ G` for a goal away from zero (`≥` a positive goal, `≤` a negative one) and `G ÷ C` for one
//! toward it, empty for a goal of 0. A value shown takes the sign of the exact value, so `−0.000001`
//! left shows as `-0.00`.
//!
//! # Lists and notices
//!
//! The tab lists the tasks in progress by deadline, then by symbol, and below them the finished
//! ones, newest end first, while they ended within [`CLOSED_SHOWN_DAYS`] days; the server stops
//! sending them after the days its settings say. A removed task is not sent at all.
//!
//! Comparing a new list with the last one ([`notices`]) gives one notice per task newly assigned
//! and per task that reached a final status (achieved or missed); nothing else (a new judgement,
//! a change of a note, a task gone) makes a notice. The tab's title takes the warning colour after
//! a list that assigned, changed substantively, finished or dropped a task, until the tab is opened
//! ([`TaskState::alert`]), and a task changed substantively carries a mark until the tab is left
//! ([`TaskState::revised`]). The first list after the login makes neither notices nor alerts.

use std::collections::BTreeSet;

use kunlun_client::common::task::days_between;
use kunlun_client::{
    instrument_label, Amount, GoalChecks, GoalCmp, GoalKind, Holding, Market, Price, QueryResult, RejectCode, TaskDay,
    TaskEntry, TaskStatus, Tasks, TradeClass,
};

use super::market::market_symbol;
use super::money::{cents_text, grouped, grouped_int};
use super::positions::PositionRow;
use super::targets::signed_lots;

/// Days a finished task stays listed after it ended.
pub const CLOSED_SHOWN_DAYS: i64 = 7;

/// Microseconds in a day.
const DAY_US: i64 = 86_400_000_000;

/// Why the last tasks query brought no list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskFailure {
    /// Answered with this status (not `4004`)
    Status(u16),
    /// Not answered within [`super::positions::QUERY_TIMEOUT_US`]
    TimedOut,
    /// Answered with status 0 but without a list the SDK could read
    Unreadable,
}

/// What a notice about a task says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskNoticeKind {
    /// The task was assigned to the account
    Assigned,
    /// The task reached this final status
    Ended(TaskStatus),
}

/// A notice about one task, made by comparing two lists ([`notices`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskNotice {
    /// What happened
    pub kind: TaskNoticeKind,
    /// The task
    pub task_id: u64,
    /// Its revision then
    pub rev: u32,
    /// Its market
    pub market: Market,
    /// Its symbol
    pub symbol: String,
    /// Its symbol's name, when the manager gave one
    pub symbol_name: Option<String>,
}

impl TaskNotice {
    /// The notice of `kind` about `e`.
    fn of(kind: TaskNoticeKind, e: &TaskEntry) -> Self {
        TaskNotice {
            kind,
            task_id: e.task_id,
            rev: e.rev,
            market: e.market,
            symbol: e.symbol.clone(),
            symbol_name: e.symbol_name.clone(),
        }
    }

    /// The symbol with its name: `贵州茅台 (600519)`, or the code alone.
    pub fn label(&self) -> String {
        task_label(&self.symbol, self.symbol_name.as_deref(), None)
    }
}

/// The text of a task's symbol, `名称 (代码)`: with the task's own name, else with `master`, the name
/// the instrument master gives (only shown, never written back to the task), else the code alone.
pub fn task_label(symbol: &str, name: Option<&str>, master: Option<&str>) -> String {
    instrument_label(symbol, name.filter(|n| !n.trim().is_empty()).or(master))
}

/// What an answer changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskAnswer {
    /// The list is another one
    pub changed: bool,
    /// The notices the new list makes against the last one
    pub notices: Vec<TaskNotice>,
}

/// What the window knows of the account's tasks (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskState {
    /// The last list answered
    tasks: Option<Tasks>,
    /// The tasks query was answered `4004`
    not_served: bool,
    /// Why the last query brought no list
    failure: Option<TaskFailure>,
    /// When the last list was answered (unix microseconds)
    read_us: Option<u64>,
    /// A list assigned, changed substantively, finished or dropped a task since the tab was
    /// last opened
    alert: bool,
    /// Tasks changed substantively since the tab was last left
    revised: BTreeSet<u64>,
}

impl TaskState {
    /// Takes the answer `r` to a tasks query at `now_us`.
    pub fn on_answer(&mut self, r: QueryResult, now_us: u64) -> TaskAnswer {
        if r.status == RejectCode::UnsupportedMessage.as_u16() {
            self.not_served = true;
            self.failure = None;
            self.read_us = None;
            self.revised.clear();
            self.alert = false;
            return TaskAnswer {
                changed: self.tasks.take().is_some(),
                notices: Vec::new(),
            };
        }
        if !r.is_ok() {
            self.failure = Some(TaskFailure::Status(r.status));
            return TaskAnswer::default();
        }
        let Some(tasks) = r.tasks else {
            self.failure = Some(TaskFailure::Unreadable);
            return TaskAnswer::default();
        };
        let tasks = *tasks;
        self.not_served = false;
        self.failure = None;
        self.read_us = Some(now_us);
        let answer = match &self.tasks {
            Some(old) => {
                self.alert |= alerts(&old.entries, &tasks.entries);
                self.revised.extend(revised(&old.entries, &tasks.entries));
                TaskAnswer {
                    changed: *old != tasks,
                    notices: notices(&old.entries, &tasks.entries),
                }
            }
            None => TaskAnswer {
                changed: true,
                notices: Vec::new(),
            },
        };
        self.revised.retain(|id| tasks.entry(*id).is_some());
        self.tasks = Some(tasks);
        answer
    }

    /// The tasks query was not answered in time.
    pub fn on_timeout(&mut self) {
        self.failure = Some(TaskFailure::TimedOut);
    }

    /// The last list answered.
    pub fn tasks(&self) -> Option<&Tasks> {
        self.tasks.as_ref()
    }

    /// Whether the server provides tasks: the tasks query was not answered `4004`.
    pub fn served(&self) -> bool {
        !self.not_served
    }

    /// Why the last query brought no list.
    pub fn failure(&self) -> Option<TaskFailure> {
        self.failure
    }

    /// When the last list was answered.
    pub fn read_us(&self) -> Option<u64> {
        self.read_us
    }

    /// Whether the tab's title takes the warning colour.
    pub fn alert(&self) -> bool {
        self.alert
    }

    /// Whether task `task_id` carries the mark of a substantive change.
    pub fn revised(&self, task_id: u64) -> bool {
        self.revised.contains(&task_id)
    }

    /// The tab was opened: its title loses the warning colour.
    pub fn on_opened(&mut self) {
        self.alert = false;
    }

    /// The tab was left: the marks of substantive changes were seen.
    pub fn on_left(&mut self) {
        self.revised.clear();
    }

    /// The tasks in progress, by deadline, then by symbol and task.
    pub fn open(&self) -> Vec<&TaskEntry> {
        let mut out: Vec<&TaskEntry> = self.entries().filter(|e| !e.is_final()).collect();
        out.sort_by(|a, b| {
            a.deadline
                .cmp(&b.deadline)
                .then_with(|| a.symbol.cmp(&b.symbol))
                .then_with(|| a.task_id.cmp(&b.task_id))
        });
        out
    }

    /// The finished tasks that ended within [`CLOSED_SHOWN_DAYS`] days before `now_us`, newest end
    /// first.
    pub fn closed(&self, now_us: u64) -> Vec<&TaskEntry> {
        let now = i64::try_from(now_us).unwrap_or(i64::MAX);
        let mut out: Vec<&TaskEntry> = self
            .entries()
            .filter(|e| e.is_final() && shown_until(e).is_none_or(|until| now < until))
            .collect();
        out.sort_by(|a, b| ended_us(b).cmp(&ended_us(a)).then_with(|| a.task_id.cmp(&b.task_id)));
        out
    }

    /// The tab's count: the tasks in progress.
    pub fn open_count(&self) -> usize {
        self.entries().filter(|e| !e.is_final()).count()
    }

    /// The A-share symbols of the tasks in progress, in the order of [`TaskState::open`], each
    /// once: the market data their live figures need.
    pub fn symbols(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for e in self.open().into_iter().filter(|e| e.market == Market::CnA) {
            if market_symbol(&e.symbol).is_some() && !out.contains(&e.symbol) {
                out.push(e.symbol.clone());
            }
        }
        out
    }

    fn entries(&self) -> impl Iterator<Item = &TaskEntry> {
        self.tasks.iter().flat_map(|t| t.entries.iter())
    }
}

/// When a final task ended: its end, else its last judgement; `None` when neither is known.
fn ended_us(e: &TaskEntry) -> Option<i64> {
    e.ended_us.or_else(|| e.last_eval.as_ref().map(|j| j.at_us))
}

/// Until when a final task is listed; `None` when its end is not known (it stays).
fn shown_until(e: &TaskEntry) -> Option<i64> {
    ended_us(e).map(|t| t.saturating_add(CLOSED_SHOWN_DAYS * DAY_US))
}

/// The notices `after` makes against `before`: one per task newly assigned, and one per task that
/// reached a final status (a status other than the final one it had under the same status
/// revision).
pub fn notices(before: &[TaskEntry], after: &[TaskEntry]) -> Vec<TaskNotice> {
    let mut out = Vec::new();
    for e in after {
        match before.iter().find(|b| b.task_id == e.task_id) {
            None => out.push(TaskNotice::of(TaskNoticeKind::Assigned, e)),
            Some(b) if e.is_final() && !(b.is_final() && b.status == e.status && b.status_rev == e.status_rev) => {
                out.push(TaskNotice::of(TaskNoticeKind::Ended(e.status), e))
            }
            Some(_) => {}
        }
    }
    out
}

/// The tasks of `after` changed substantively since `before`: a later revision that is a
/// substantive change.
pub fn revised(before: &[TaskEntry], after: &[TaskEntry]) -> Vec<u64> {
    after
        .iter()
        .filter(|e| e.substantive && before.iter().any(|b| b.task_id == e.task_id && b.rev < e.rev))
        .map(|e| e.task_id)
        .collect()
}

/// Whether `after` assigned, changed substantively, finished or dropped a task against `before`.
pub fn alerts(before: &[TaskEntry], after: &[TaskEntry]) -> bool {
    let dropped = before.iter().any(|b| !after.iter().any(|e| e.task_id == b.task_id));
    dropped || !notices(before, after).is_empty() || !revised(before, after).is_empty()
}

/// The position row of the cash trade class of `symbol` of `market` among `rows`.
fn cash_row<'a>(rows: &'a [PositionRow], market: Market, symbol: &str) -> Option<&'a PositionRow> {
    rows.iter()
        .find(|r| r.market == market && r.symbol == symbol && r.trade_class == TradeClass::Cash && r.position.is_some())
}

/// The live figures of `symbol` of `market` among `rows` (every row of the positions tab): the
/// position of its cash trade class at the row's price with its average cost, or flat.
pub fn holding_of(rows: &[PositionRow], market: Market, symbol: &str) -> Holding {
    match cash_row(rows, market, symbol) {
        Some(r) => Holding::live(r.qty(), r.live.price, r.position.as_ref().and_then(|p| p.avg_cost)),
        None => Holding::FLAT,
    }
}

/// What a card measures a task on: the live figures of its symbol and how today's trades moved
/// them ([`figures_of`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskFigures {
    /// The live figures ([`holding_of`])
    pub now: Holding,
    /// Shares or units bought (+) or sold (−) since the open: `qty − q_open`
    pub day_qty: i64,
    /// `day_qty` at the live price; `None` without a price (0 when nothing changed)
    pub day_value: Option<Amount>,
    /// The average cost at the open, as today's 08:00 judgement measured it; `None` before it ran
    /// or without a position at the open
    pub open_cost: Option<Price>,
    /// The live price
    pub price: Option<Price>,
}

/// The figures a card measures `e` on among `rows` (every row of the positions tab) on `today`.
pub fn figures_of(rows: &[PositionRow], e: &TaskEntry, today: Option<TaskDay>) -> TaskFigures {
    let row = cash_row(rows, e.market, &e.symbol);
    let q_open = row.and_then(|r| r.position.as_ref()).map_or(0, |p| p.q_open);
    let price = row.and_then(|r| r.live.price);
    let now = holding_of(rows, e.market, &e.symbol);
    let day_qty = now.qty.saturating_sub(q_open);
    TaskFigures {
        now,
        day_qty,
        day_value: Holding::live(day_qty, price, None).value,
        open_cost: e
            .last_eval
            .as_ref()
            .filter(|j| today == Some(j.day))
            .and_then(|j| j.avg_cost),
        price,
    }
}

/// Calendar days from `today` to the deadline of `e`, at least 0.
pub fn days_left(e: &TaskEntry, today: TaskDay) -> i64 {
    days_between(today, e.deadline).max(0)
}

/// Whether every goal of a task in progress is met live while the server's status still says in
/// progress: met, to be confirmed by the next 08:00 judgement.
pub fn met_pending(e: &TaskEntry, live: Option<&GoalChecks>) -> bool {
    !e.is_final() && live.is_some_and(GoalChecks::all_met)
}

/// One goal of a task as a card shows it (see the module documentation).
#[derive(Debug, Clone, PartialEq)]
pub struct GoalLine {
    /// Which goal
    pub kind: GoalKind,
    /// Its direction
    pub cmp: GoalCmp,
    /// The goal value
    pub goal: GoalValueText,
    /// What today's trades did toward the goal (`今日`), negative when away from it; `None` while
    /// not known (the live figures, a price for a market value, the average cost at the open)
    pub today: Option<GoalValueText>,
    /// `今日` as a percentage of the goal, rounded down
    pub today_pct: Option<i64>,
    /// The current value; `None` while the live figures are not known or there is none (no
    /// average cost without a position, no market value without a price)
    pub now: Option<GoalValueText>,
    /// The current value as a percentage of the goal, rounded to show no more progress than made
    pub now_pct: Option<i64>,
    /// What is left to the goal in its direction (`剩余`), 0 or below once met; `None` without a
    /// current value
    pub left: Option<GoalValueText>,
    /// `剩余` as a percentage of the goal, rounded up
    pub left_pct: Option<i64>,
    /// Whether the goal is met; `None` while the live figures are not known
    pub met: Option<bool>,
    /// How full the progress bar is, 0 to 1; `None` while the live figures are not known
    pub fill: Option<f32>,
}

/// A value of a goal: as the card shows it, and in full for the hover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalValueText {
    /// As shown: lots, cents or a price with two decimals
    pub shown: String,
    /// Exact: shares or units, the whole amount, the whole price
    pub full: String,
}

/// The goals of `e` in the order quantity, market value, average cost, measured on `figures`
/// (`None` while the live figures are not known).
pub fn goal_lines(e: &TaskEntry, figures: Option<&TaskFigures>) -> Vec<GoalLine> {
    let now = figures.map(|f| &f.now);
    let checks = now.map(|h| e.live_checks(h));
    let mut out = Vec::new();
    if let Some(g) = &e.goals.qty {
        let measure = Measure {
            cmp: g.cmp,
            goal: i128::from(g.value),
            now: now.map(|h| i128::from(h.qty)),
            day: figures.map(|f| i128::from(f.day_qty)),
        };
        let text = |v: i128| i64::try_from(v).ok().map(|q| qty_value(e.market, q));
        out.push(measure.line(
            GoalKind::Qty,
            qty_value(e.market, g.value),
            checks.as_ref().and_then(|c| c.qty).map(|c| c.met),
            text,
        ));
    }
    if let Some(g) = &e.goals.value {
        let measure = Measure {
            cmp: g.cmp,
            goal: g.value.0,
            now: now.and_then(|h| h.value).map(|a| a.0),
            day: figures.and_then(|f| f.day_value).map(|a| a.0),
        };
        let text = |v: i128| Some(signed_amount(Amount(v)));
        out.push(measure.line(
            GoalKind::Value,
            amount_value(g.value),
            checks.as_ref().and_then(|c| c.value).map(|c| c.met),
            text,
        ));
    }
    if let Some(g) = &e.goals.avg_cost {
        let cost = now.and_then(|h| h.avg_cost);
        let open = figures.and_then(|f| f.open_cost);
        // One scale for the goal, the cost now and the cost at the open.
        let scale = [Some(g.value), cost, open]
            .into_iter()
            .flatten()
            .map(|p| p.scale)
            .max()
            .unwrap_or(0);
        let at = |p: Price| scaled(p, scale);
        let measure = Measure {
            cmp: g.cmp,
            goal: at(g.value).unwrap_or(0),
            now: cost.and_then(at),
            day: cost
                .and_then(at)
                .zip(open.and_then(at))
                .and_then(|(c, o)| c.checked_sub(o)),
        };
        let text = |v: i128| {
            i64::try_from(v)
                .ok()
                .map(|m| signed_price(e.market, Price { mantissa: m, scale }))
        };
        out.push(measure.line(
            GoalKind::AvgCost,
            price_value(e.market, g.value),
            checks.as_ref().and_then(|c| c.avg_cost).map(|c| c.met),
            text,
        ));
    }
    out
}

/// One goal's figures in one unit: shares, amount mantissas, or price mantissas at a scale they
/// share.
#[derive(Debug, Clone, Copy)]
struct Measure {
    /// Direction of the goal
    cmp: GoalCmp,
    /// The goal `G`
    goal: i128,
    /// The current value `C`
    now: Option<i128>,
    /// How much today's trades changed `C`
    day: Option<i128>,
}

impl Measure {
    /// The line of goal `kind` showing the goal as `goal`, with `met` from the goal's check and
    /// the other values shown by `text`.
    fn line(
        self,
        kind: GoalKind,
        goal: GoalValueText,
        met: Option<bool>,
        text: impl Fn(i128) -> Option<GoalValueText>,
    ) -> GoalLine {
        // +1 for at least, −1 for at most: the way the current value moves toward the goal.
        let dir: i128 = match self.cmp {
            GoalCmp::Gte => 1,
            GoalCmp::Lte => -1,
        };
        let size = self.goal.checked_abs().unwrap_or(0);
        // Away from zero (`≥` a positive goal, `≤` a negative one), or toward it.
        let away = self.goal.signum() == dir;
        let today = self.day.and_then(|d| d.checked_mul(dir));
        let left = self
            .now
            .and_then(|n| self.goal.checked_sub(n))
            .and_then(|l| l.checked_mul(dir));
        let fill = met.map(|met| match self.now {
            _ if met => 1.0,
            Some(n) if away => ratio(n, self.goal),
            Some(n) => ratio(self.goal, n),
            None => 0.0,
        });
        GoalLine {
            kind,
            cmp: self.cmp,
            goal,
            today: today.and_then(&text),
            today_pct: today.and_then(|d| percent(d, size, false)),
            now: self.now.and_then(&text),
            now_pct: self.now.and_then(|n| percent(n, self.goal, !away)),
            left: left.and_then(&text),
            left_pct: left.and_then(|l| percent(l, size, true)),
            met,
            fill,
        }
    }
}

/// `100 × num ÷ den`, rounded down, or up when `up`; `None` for a `den` of 0.
fn percent(num: i128, den: i128, up: bool) -> Option<i64> {
    if den == 0 {
        return None;
    }
    let (n, d) = if den < 0 {
        (num.checked_neg()?, den.checked_neg()?)
    } else {
        (num, den)
    };
    let n = n.checked_mul(100)?;
    let q = if up {
        n.checked_neg()?.div_euclid(d).checked_neg()?
    } else {
        n.div_euclid(d)
    };
    i64::try_from(q).ok()
}

/// `num ÷ den` within 0 to 1, for the progress bar; 0 for a `den` of 0.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
fn ratio(num: i128, den: i128) -> f32 {
    if den == 0 {
        0.0
    } else {
        (num as f64 / den as f64).clamp(0.0, 1.0) as f32
    }
}

/// The mantissa of `p` at `scale` (at least its own).
fn scaled(p: Price, scale: u8) -> Option<i128> {
    let factor = 10i128.checked_pow(u32::from(scale.checked_sub(p.scale)?))?;
    i128::from(p.mantissa).checked_mul(factor)
}

/// A quantity goal or current quantity: lots for A-shares, units with separators otherwise; the
/// shares or units in full.
fn qty_value(market: Market, q: i64) -> GoalValueText {
    let shown = if market == Market::CnA {
        signed_lots(q)
    } else {
        grouped_int(q)
    };
    GoalValueText {
        shown,
        full: grouped_int(q),
    }
}

/// An amount with separators and two decimals, and exact.
fn amount_value(a: Amount) -> GoalValueText {
    GoalValueText {
        shown: grouped(a),
        full: a.to_string(),
    }
}

/// A price with two decimals for A-shares, as it is otherwise, and exact.
fn price_value(market: Market, p: Price) -> GoalValueText {
    GoalValueText {
        shown: cost_text(market, p),
        full: p.to_string(),
    }
}

/// `text` (a magnitude) with `-` when `negative`.
fn minus(negative: bool, text: &str) -> String {
    if negative {
        format!("-{text}")
    } else {
        text.to_string()
    }
}

/// An amount with separators and two decimals, signed like the exact value: `1,956,702.00`,
/// `-4,200,000.00`, `-0.00` for `-0.004`.
pub fn signed_amount(a: Amount) -> GoalValueText {
    GoalValueText {
        shown: minus(a.is_negative(), &grouped(a.abs())),
        full: a.to_string(),
    }
}

/// An average cost as a card shows it ([`cost_text`]), signed like the exact value: `19.59`,
/// `-4.41`, `-0.00` for `-0.000001`.
pub fn signed_price(market: Market, p: Price) -> GoalValueText {
    let abs = Price {
        mantissa: p.mantissa.saturating_abs(),
        scale: p.scale,
    };
    GoalValueText {
        shown: minus(p.mantissa < 0, &cost_text(market, abs)),
        full: p.to_string(),
    }
}

/// The average cost or a price of `market` as a card shows it: two decimals for A-shares
/// (`1654.41`), as it is otherwise.
pub fn cost_text(market: Market, p: Price) -> String {
    if market == Market::CnA {
        cents_text(i128::from(p.mantissa), p.scale).unwrap_or_else(|| p.to_string())
    } else {
        p.to_string()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use kunlun_client::{
        Ccy, Goal, GoalCheck, PositionSnapshot, PrevGoals, QueryKind, TaskEval, TaskField, TaskGoals, TasksHeader,
    };

    use super::*;
    use crate::model::positions::{LiveFigures, PriceSource};

    pub(crate) fn day(s: &str) -> TaskDay {
        s.parse().unwrap()
    }

    fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    /// 2026-11-12 10:35 Shanghai.
    pub(crate) const NOW: u64 = 1_794_450_900_000_000;

    /// The building task of the worked example: 600519, at least 200 lots, a market value of at
    /// least 30,000,000.00 and an average cost of at most 1650.00 by 2026-11-15, in progress.
    pub(crate) fn building(task_id: u64) -> TaskEntry {
        TaskEntry {
            task_id,
            rev: 1,
            rev_us: 1_794_369_600_000_000,
            changed: vec![],
            substantive: false,
            market: Market::CnA,
            symbol: "600519".into(),
            symbol_name: Some("贵州茅台".into()),
            ccy: Ccy::CNY,
            goals: TaskGoals {
                qty: Some(Goal::new(GoalCmp::Gte, 20_000)),
                value: Some(Goal::new(GoalCmp::Gte, amt("30000000.00"))),
                avg_cost: Some(Goal::new(GoalCmp::Lte, px("1650.00"))),
            },
            prev: None,
            deadline: day("2026-11-15"),
            last_trading_day: Some(day("2026-11-13")),
            note: Some("分三天建仓，避开午盘".into()),
            status: TaskStatus::InProgress,
            status_rev: 1,
            judged_from: day("2026-11-11"),
            assigned_us: 1_794_369_600_000_000,
            ended_us: None,
            created_by: "mgr_a001".into(),
            last_eval: None,
        }
    }

    /// A reducing task of 000001: at most 100 lots by `deadline`, with `status`.
    pub(crate) fn reducing(task_id: u64, deadline: &str, status: TaskStatus, ended_us: Option<i64>) -> TaskEntry {
        TaskEntry {
            symbol: "000001".into(),
            symbol_name: None,
            goals: TaskGoals {
                qty: Some(Goal::new(GoalCmp::Lte, 10_000)),
                ..TaskGoals::default()
            },
            deadline: day(deadline),
            last_trading_day: None,
            note: None,
            status,
            ended_us,
            ..building(task_id)
        }
    }

    pub(crate) fn tasks(entries: Vec<TaskEntry>) -> Tasks {
        Tasks {
            header: TasksHeader {
                generation: 3,
                published_us: 1,
                last_eval_day: Some(day("2026-11-12")),
            },
            entries,
        }
    }

    pub(crate) fn answer(status: u16, tasks: Option<Tasks>) -> QueryResult {
        QueryResult {
            request_id: 1,
            kind: QueryKind::Tasks,
            status,
            orders: vec![],
            replies: vec![],
            positions: vec![],
            intraday: vec![],
            rounds: vec![],
            drawdowns: vec![],
            pnl: vec![],
            pnl_drawdowns: vec![],
            order_pnls: vec![],
            targets: vec![],
            cash: vec![],
            risk_plan: None,
            tasks: tasks.map(Box::new),
            parts: 1,
        }
    }

    fn qty_check(goal: Goal<i64>, q: i64) -> GoalCheck<i64> {
        goal.check(Some(&q))
    }

    /// The figures of `qty` shares now, `q_open` at the open, at `price`, with the average cost
    /// `avg` now and `open_cost` at the open.
    fn figs(qty: i64, q_open: i64, price: Option<&str>, avg: Option<&str>, open_cost: Option<&str>) -> TaskFigures {
        let price = price.map(px);
        TaskFigures {
            now: Holding::live(qty, price, avg.map(px)),
            day_qty: qty - q_open,
            day_value: Holding::live(qty - q_open, price, None).value,
            open_cost: open_cost.map(px),
            price,
        }
    }

    /// A task of 600519 with the one goal `goals`.
    fn task_of(goals: TaskGoals) -> TaskEntry {
        TaskEntry { goals, ..building(30) }
    }

    /// `今日`, `当前` and `剩余` of `line` as shown, each with its percentage.
    fn shown(line: &GoalLine) -> [(String, Option<i64>); 3] {
        let text = |v: &Option<GoalValueText>| v.as_ref().map_or_else(|| "—".to_string(), |v| v.shown.clone());
        [
            (text(&line.today), line.today_pct),
            (text(&line.now), line.now_pct),
            (text(&line.left), line.left_pct),
        ]
    }

    fn row3(
        today: (&str, Option<i64>),
        now: (&str, Option<i64>),
        left: (&str, Option<i64>),
    ) -> [(String, Option<i64>); 3] {
        [
            (today.0.to_string(), today.1),
            (now.0.to_string(), now.1),
            (left.0.to_string(), left.1),
        ]
    }

    #[test]
    fn quantity_goals_take_the_sign_of_goal_minus_current() {
        // At least 20,000 shares: 20,000 meets it, 19,999 is one share short.
        let gte = Goal::new(GoalCmp::Gte, 20_000);
        assert_eq!(
            qty_check(gte, 20_000),
            GoalCheck {
                diff: Some(0),
                met: true
            }
        );
        assert_eq!(
            qty_check(gte, 19_999),
            GoalCheck {
                diff: Some(1),
                met: false
            }
        );
        // At most 10,000 shares: 10,000 meets it; at most 0 with a short position of 100 too.
        assert_eq!(
            qty_check(Goal::new(GoalCmp::Lte, 10_000), 10_000),
            GoalCheck {
                diff: Some(0),
                met: true
            }
        );
        assert_eq!(
            qty_check(Goal::new(GoalCmp::Lte, 0), -100),
            GoalCheck {
                diff: Some(100),
                met: true
            }
        );
    }

    #[test]
    fn a_market_value_built_today_reads_as_a_share_of_the_goal() {
        // 市值 ≥ 2,500,000.00, 100 shares bought today at 5432.98: 543,298.00 is 21.73 %.
        let e = task_of(TaskGoals {
            value: Some(Goal::new(GoalCmp::Gte, amt("2500000.00"))),
            ..TaskGoals::default()
        });
        let lines = goal_lines(&e, Some(&figs(100, 0, Some("5432.98"), Some("5433.100000"), None)));
        let l = &lines[0];
        assert_eq!(l.goal.shown, "2,500,000.00");
        assert_eq!(
            shown(l),
            row3(
                ("543,298.00", Some(21)),
                ("543,298.00", Some(21)),
                ("1,956,702.00", Some(79))
            ),
            "now rounded down, left up"
        );
        assert_eq!(l.met, Some(false));
        assert!((l.fill.unwrap() - 0.217_319_2).abs() < 1e-6);
        // Held from yesterday, 100 more today: today counts only the shares bought, at the price
        // now, not the move of the price of the shares held.
        let l = &goal_lines(&e, Some(&figs(200, 100, Some("5432.98"), None, None)))[0];
        assert_eq!(
            shown(l),
            row3(
                ("543,298.00", Some(21)),
                ("1,086,596.00", Some(43)),
                ("1,413,404.00", Some(57))
            )
        );
        // Past the goal: over 100 %, a negative left, a full bar.
        let l = &goal_lines(&e, Some(&figs(500, 500, Some("5500.00"), None, None)))[0];
        assert_eq!(
            shown(l),
            row3(
                ("0.00", Some(0)),
                ("2,750,000.00", Some(110)),
                ("-250,000.00", Some(-10))
            )
        );
        assert_eq!((l.met, l.fill), (Some(true), Some(1.0)));
        // Exactly the goal.
        let l = &goal_lines(&e, Some(&figs(500, 0, Some("5000.00"), None, None)))[0];
        assert_eq!(
            shown(l),
            row3(
                ("2,500,000.00", Some(100)),
                ("2,500,000.00", Some(100)),
                ("0.00", Some(0))
            )
        );
        // No price: no market value, nothing measured but the met.
        let l = &goal_lines(&e, Some(&figs(100, 0, None, None, None)))[0];
        assert_eq!(shown(l), row3(("—", None), ("—", None), ("—", None)));
        assert_eq!((l.met, l.fill), (Some(false), Some(0.0)));
    }

    #[test]
    fn a_goal_toward_zero_rounds_its_current_share_up() {
        // 数量 ≤ 100 lots, 350 at the open, 300.5 now: 49.5 lots done today, 200.5 left.
        let e = task_of(TaskGoals {
            qty: Some(Goal::new(GoalCmp::Lte, 10_000)),
            ..TaskGoals::default()
        });
        let l = &goal_lines(&e, Some(&figs(30_050, 35_000, Some("10.00"), None, None)))[0];
        assert_eq!(
            shown(l),
            row3(("49.5", Some(49)), ("300.5", Some(301)), ("200.5", Some(201))),
            "301 % − 201 % = the goal"
        );
        assert_eq!(l.met, Some(false));
        assert!((l.fill.unwrap() - 10_000.0 / 30_050.0).abs() < 1e-6, "goal ÷ current");
        // Bought back today: today is negative.
        let l = &goal_lines(&e, Some(&figs(30_050, 30_000, Some("10.00"), None, None)))[0];
        assert_eq!(l.today.as_ref().map(|v| v.shown.as_str()), Some("-0.5"));
        assert_eq!(l.today_pct, Some(-1), "rounded down");
        // Within the bound: met, a full bar.
        let l = &goal_lines(&e, Some(&figs(5_000, 30_000, Some("10.00"), None, None)))[0];
        assert_eq!(shown(l), row3(("250", Some(250)), ("50", Some(50)), ("-50", Some(-50))));
        assert_eq!((l.met, l.fill), (Some(true), Some(1.0)));
        // 数量 ≤ 0: no percentages; the bar fills only once flat.
        let clear = task_of(TaskGoals {
            qty: Some(Goal::new(GoalCmp::Lte, 0)),
            ..TaskGoals::default()
        });
        let l = &goal_lines(&clear, Some(&figs(5_000, 8_000, Some("10.00"), None, None)))[0];
        assert_eq!(shown(l), row3(("30", None), ("50", None), ("50", None)));
        assert_eq!((l.met, l.fill), (Some(false), Some(0.0)));
        let l = &goal_lines(&clear, Some(&figs(0, 8_000, Some("10.00"), None, None)))[0];
        assert_eq!(
            (l.left.as_ref().map(|v| v.shown.as_str()), l.met, l.fill),
            (Some("0"), Some(true), Some(1.0))
        );
    }

    #[test]
    fn a_short_goal_counts_like_a_long_one() {
        // 数量 ≤ -100 lots (a short of 100), short 30 lots sold today.
        let e = task_of(TaskGoals {
            qty: Some(Goal::new(GoalCmp::Lte, -10_000)),
            ..TaskGoals::default()
        });
        let l = &goal_lines(&e, Some(&figs(-3_000, 0, Some("10.00"), None, None)))[0];
        assert_eq!(shown(l), row3(("30", Some(30)), ("-30", Some(30)), ("70", Some(70))));
        assert!((l.fill.unwrap() - 0.3).abs() < 1e-6);
        // 数量 ≥ -100 lots: covering a short of 300 lots, 50 bought back today.
        let cover = task_of(TaskGoals {
            qty: Some(Goal::new(GoalCmp::Gte, -10_000)),
            ..TaskGoals::default()
        });
        let l = &goal_lines(&cover, Some(&figs(-30_000, -35_000, Some("10.00"), None, None)))[0];
        assert_eq!(
            shown(l),
            row3(("50", Some(50)), ("-300", Some(300)), ("200", Some(200)))
        );
    }

    #[test]
    fn average_costs_compare_exactly_and_show_the_exact_sign() {
        // 均价 ≤ 1650.00: 1660.00 at the open (today's judgement), 1654.41 now.
        let e = task_of(TaskGoals {
            avg_cost: Some(Goal::new(GoalCmp::Lte, px("1650.00"))),
            ..TaskGoals::default()
        });
        let l = &goal_lines(
            &e,
            Some(&figs(
                1_000,
                500,
                Some("1700.00"),
                Some("1654.413500"),
                Some("1660.000000"),
            )),
        )[0];
        assert_eq!(
            shown(l),
            row3(("5.59", Some(0)), ("1654.41", Some(101)), ("4.41", Some(1)))
        );
        assert_eq!(l.left.as_ref().map(|v| v.full.as_str()), Some("4.413500"));
        assert!((l.fill.unwrap() - 1650.0 / 1654.4135).abs() < 1e-6);
        // Without today's judgement there is no cost at the open.
        let l = &goal_lines(&e, Some(&figs(1_000, 500, Some("1700.00"), Some("1654.413500"), None)))[0];
        assert_eq!((l.today.as_ref(), l.today_pct), (None, None));
        // One millionth over is not met and shows 0.00 left; one under is met and shows -0.00.
        let l = &goal_lines(
            &e,
            Some(&figs(1_000, 1_000, Some("1700.00"), Some("1650.000001"), None)),
        )[0];
        assert_eq!(
            (l.left.as_ref().map(|v| v.shown.as_str()), l.met),
            (Some("0.00"), Some(false))
        );
        let l = &goal_lines(
            &e,
            Some(&figs(1_000, 1_000, Some("1700.00"), Some("1649.999999"), None)),
        )[0];
        assert_eq!(
            (l.left.as_ref().map(|v| v.shown.as_str()), l.met),
            (Some("-0.00"), Some(true))
        );
        assert_eq!(cost_text(Market::CnA, px("1649.503181")), "1649.50");
        assert_eq!(cost_text(Market::Fx, px("1.083450")), "1.083450");
    }

    #[test]
    fn market_values_show_cents_with_the_exact_sign() {
        let shown = |s: &str| signed_amount(amt(s)).shown;
        assert_eq!(
            [shown("9600000"), shown("-4200000"), shown("-0.004"), shown("0")],
            ["9,600,000.00", "-4,200,000.00", "-0.00", "0.00"]
        );
        assert_eq!(percent(1, 3, false), Some(33));
        assert_eq!(
            (percent(1, 3, true), percent(-1, 3, true), percent(-1, 3, false)),
            (Some(34), Some(-33), Some(-34))
        );
        assert_eq!((percent(5, -10, false), percent(5, 0, false)), (Some(-50), None));
    }

    #[test]
    fn goals_without_a_current_value_have_nothing_left() {
        let e = building(12);
        // No position: no average cost; a flat position is worth 0 without a price.
        let flat = figs(0, 0, None, None, None);
        let lines = goal_lines(&e, Some(&flat));
        let cost = lines.iter().find(|l| l.kind == GoalKind::AvgCost).unwrap();
        assert_eq!(
            (cost.now.as_ref(), cost.left.as_ref(), cost.met, cost.fill),
            (None, None, Some(false), Some(0.0))
        );
        let value = lines.iter().find(|l| l.kind == GoalKind::Value).unwrap();
        assert_eq!(
            (value.now.as_ref().map(|v| v.shown.as_str()), value.now_pct, value.met),
            (Some("0.00"), Some(0), Some(false))
        );
        // 500 shares without a price: no market value, not met.
        let lines = goal_lines(&e, Some(&figs(500, 0, None, Some("1600.000000"), None)));
        let value = lines.iter().find(|l| l.kind == GoalKind::Value).unwrap();
        assert_eq!(
            (value.now.as_ref(), value.left.as_ref(), value.today.as_ref(), value.met),
            (None, None, None, Some(false))
        );
        // Live figures not known: nothing measured.
        let lines = goal_lines(&e, None);
        assert!(lines.iter().all(|l| l.now.is_none()
            && l.left.is_none()
            && l.today.is_none()
            && l.met.is_none()
            && l.fill.is_none()));
        assert_eq!(
            lines.iter().map(|l| l.goal.shown.as_str()).collect::<Vec<_>>(),
            ["200", "30,000,000.00", "1650.00"]
        );
    }

    #[test]
    fn every_goal_is_measured_on_its_own() {
        // 12,000 shares at 1,700.00 with an average cost of 1,630.407500: the quantity and the
        // value are short, the cost is met.
        let e = building(12);
        let now = figs(12_000, 12_000, Some("1700.00"), Some("1630.407500"), None);
        let lines = goal_lines(&e, Some(&now));
        let shown: Vec<(GoalKind, String, String, String, Option<bool>)> = lines
            .iter()
            .map(|l| {
                (
                    l.kind,
                    l.goal.shown.clone(),
                    l.now.clone().unwrap().shown,
                    l.left.clone().unwrap().shown,
                    l.met,
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                (GoalKind::Qty, "200".into(), "120".into(), "80".into(), Some(false)),
                (
                    GoalKind::Value,
                    "30,000,000.00".into(),
                    "20,400,000.00".into(),
                    "9,600,000.00".into(),
                    Some(false)
                ),
                (
                    GoalKind::AvgCost,
                    "1650.00".into(),
                    "1630.41".into(),
                    "-19.59".into(),
                    Some(true)
                ),
            ]
        );
        assert_eq!(
            (lines[0].now.clone().unwrap().full, lines[0].left.clone().unwrap().full),
            ("12,000".to_string(), "8,000".to_string())
        );
        let checks = e.live_checks(&now.now);
        assert!(!checks.all_met() && !met_pending(&e, Some(&checks)));
        // Two of three met is not met; all three met while in progress waits for 08:00.
        let met = figs(22_000, 22_000, Some("1605.00"), Some("1649.503181"), None);
        let checks = e.live_checks(&met.now);
        assert!(checks.all_met() && met_pending(&e, Some(&checks)));
        let lines = goal_lines(&e, Some(&met));
        assert_eq!(
            lines.iter().map(|l| l.left.clone().unwrap().shown).collect::<Vec<_>>(),
            ["-20", "-5,310,000.00", "-0.50"]
        );
        let done = TaskEntry {
            status: TaskStatus::Achieved,
            ..e
        };
        assert!(!met_pending(&done, Some(&checks)), "a final task waits for nothing");
    }

    fn row(symbol: &str, class: TradeClass, qty: i64, price: Option<&str>, avg: Option<&str>) -> PositionRow {
        let snap = PositionSnapshot {
            market: Market::CnA,
            symbol: symbol.into(),
            trade_class: class,
            ccy: Ccy::CNY,
            trading_day: 20_261_112,
            q_open: qty,
            qty,
            lots: 1,
            cost: Amount::ZERO,
            avg_cost: avg.map(px),
            avg_px: None,
            mark: None,
            mark_kind: kunlun_client::MarkKind::None,
            mark_ts_us: 0,
            mark_stale: false,
            prev_close: None,
            fifo_rev: 0,
            figures: Default::default(),
        };
        PositionRow {
            market: Market::CnA,
            symbol: symbol.into(),
            trade_class: class,
            ccy: Ccy::CNY,
            position: Some(snap),
            target: None,
            intraday: None,
            round: None,
            drawdown: None,
            live: LiveFigures {
                price: price.map(px),
                source: PriceSource::Live,
                ..LiveFigures::default()
            },
        }
    }

    #[test]
    fn live_figures_come_from_the_cash_position_at_its_latest_price() {
        let rows = [
            row(
                "600519",
                TradeClass::MarginBuy,
                900,
                Some("1710.00"),
                Some("1500.000000"),
            ),
            row("600519", TradeClass::Cash, 15_000, Some("1710.00"), Some("1640.100000")),
        ];
        let h = holding_of(&rows, Market::CnA, "600519");
        assert_eq!(
            (h.qty, h.value, h.avg_cost),
            (15_000, Some(amt("25650000")), Some(px("1640.100000")))
        );
        assert_eq!(holding_of(&rows, Market::CnA, "000001"), Holding::FLAT, "not held");
        assert_eq!(holding_of(&rows, Market::Fx, "600519"), Holding::FLAT);
        // A position closed today keeps no average cost.
        let flat = [row("600519", TradeClass::Cash, 0, Some("1710.00"), Some("1640.100000"))];
        assert_eq!(holding_of(&flat, Market::CnA, "600519"), Holding::FLAT);
    }

    #[test]
    fn today_is_measured_from_the_open() {
        // 15,000 shares now, 10,000 at the open: 5,000 bought today, worth 8,550,000.00 at 1710.00.
        let mut cash = row("600519", TradeClass::Cash, 15_000, Some("1710.00"), Some("1640.100000"));
        cash.position.as_mut().unwrap().q_open = 10_000;
        let rows = [row("600519", TradeClass::MarginBuy, 900, Some("1710.00"), None), cash];
        let mut e = building(12);
        let f = figures_of(&rows, &e, Some(day("2026-11-12")));
        assert_eq!(
            (f.now.qty, f.day_qty, f.day_value, f.open_cost, f.price),
            (15_000, 5_000, Some(amt("8550000")), None, Some(px("1710.00")))
        );
        // The average cost at the open is the one today's 08:00 judgement measured.
        e.last_eval = Some(TaskEval {
            day: day("2026-11-12"),
            rev: 1,
            at_us: 1,
            basis: Default::default(),
            status: TaskStatus::InProgress,
            late: false,
            cost_exact: true,
            qty: 10_000,
            value: None,
            avg_cost: Some(px("1630.407500")),
            mark: None,
            mark_kind: kunlun_client::MarkKind::None,
            mark_ts_us: 0,
            goals: GoalChecks::default(),
        });
        assert_eq!(
            figures_of(&rows, &e, Some(day("2026-11-12"))).open_cost,
            Some(px("1630.407500"))
        );
        assert_eq!(
            figures_of(&rows, &e, Some(day("2026-11-13"))).open_cost,
            None,
            "yesterday's judgement"
        );
        // Not held: flat, nothing done today; closed today: every share of the open sold.
        let f = figures_of(&rows[..1], &e, None);
        assert_eq!((f.now, f.day_qty, f.day_value), (Holding::FLAT, 0, Some(Amount::ZERO)));
        let mut closed = row("600519", TradeClass::Cash, 0, Some("1710.00"), None);
        closed.position.as_mut().unwrap().q_open = 10_000;
        let f = figures_of(&[closed], &e, None);
        assert_eq!((f.day_qty, f.day_value), (-10_000, Some(amt("-17100000"))));
    }

    #[test]
    fn the_tab_lists_tasks_in_progress_by_deadline_and_finished_ones_for_seven_days() {
        let now = i64::try_from(NOW).unwrap();
        let mut s = TaskState::default();
        s.on_answer(
            answer(
                0,
                Some(tasks(vec![
                    building(12),
                    reducing(15, "2026-11-13", TaskStatus::InProgress, None),
                    reducing(16, "2026-11-10", TaskStatus::Missed, Some(now - DAY_US)),
                    reducing(
                        17,
                        "2026-11-05",
                        TaskStatus::Achieved,
                        Some(now - CLOSED_SHOWN_DAYS * DAY_US),
                    ),
                    reducing(18, "2026-11-11", TaskStatus::Achieved, Some(now - 2 * DAY_US)),
                ])),
            ),
            NOW,
        );
        assert_eq!(
            s.open().iter().map(|e| e.task_id).collect::<Vec<_>>(),
            [15, 12],
            "nearest deadline first"
        );
        assert_eq!(s.open_count(), 2);
        assert_eq!(
            s.closed(NOW).iter().map(|e| e.task_id).collect::<Vec<_>>(),
            [16, 18],
            "newest end first; one ended seven days ago is gone"
        );
        assert_eq!(s.closed(NOW - 1).len(), 3, "a moment before, it was still listed");
        assert_eq!(s.symbols(), ["000001", "600519"]);
        // Days left are calendar days, never below zero.
        assert_eq!(
            (
                days_left(&building(12), day("2026-11-12")),
                days_left(&building(12), day("2026-11-16"))
            ),
            (3, 0)
        );
    }

    #[test]
    fn answers_replace_the_list_and_failures_keep_it() {
        let mut s = TaskState::default();
        assert_eq!((s.tasks(), s.served(), s.failure()), (None, true, None));
        let first = s.on_answer(answer(0, Some(tasks(vec![building(12)]))), NOW);
        assert_eq!(
            first,
            TaskAnswer {
                changed: true,
                notices: vec![]
            },
            "the first list makes no notice"
        );
        assert!(!s.alert());
        assert_eq!(s.read_us(), Some(NOW));
        // A failure keeps the list and is named until the next list.
        assert_eq!(s.on_answer(answer(6003, None), NOW + 1), TaskAnswer::default());
        assert_eq!(
            (s.tasks().map(|t| t.entries.len()), s.failure()),
            (Some(1), Some(TaskFailure::Status(6003)))
        );
        s.on_timeout();
        assert_eq!(s.failure(), Some(TaskFailure::TimedOut));
        s.on_answer(answer(0, None), NOW + 2);
        assert_eq!((s.failure(), s.read_us()), (Some(TaskFailure::Unreadable), Some(NOW)));
        assert!(
            !s.on_answer(answer(0, Some(tasks(vec![building(12)]))), NOW + 3).changed,
            "the same list"
        );
        assert_eq!(s.failure(), None);
        // 4004: tasks are not available, which is not an empty list.
        assert!(s.on_answer(answer(4004, None), NOW + 4).changed);
        assert_eq!(
            (s.tasks(), s.served(), s.failure(), s.open_count()),
            (None, false, None, 0)
        );
        let again = s.on_answer(answer(0, Some(tasks(vec![building(12)]))), NOW + 5);
        assert!(
            again.changed && again.notices.is_empty() && s.served(),
            "after 4004 the list counts as the first"
        );
    }

    #[test]
    fn notices_tell_new_tasks_and_final_statuses_only() {
        let before = vec![
            building(12),
            reducing(15, "2026-11-13", TaskStatus::InProgress, None),
            reducing(16, "2026-11-10", TaskStatus::Missed, Some(1)),
        ];
        // A new judgement, a note and a substantive change of task 12, task 16 gone: no notice.
        let mut judged = building(12);
        judged.last_eval = Some(TaskEval {
            day: day("2026-11-12"),
            rev: 1,
            at_us: 1,
            basis: Default::default(),
            status: TaskStatus::InProgress,
            late: false,
            cost_exact: true,
            qty: 12_000,
            value: None,
            avg_cost: None,
            mark: None,
            mark_kind: kunlun_client::MarkKind::None,
            mark_ts_us: 0,
            goals: GoalChecks::default(),
        });
        let quiet = vec![judged.clone(), reducing(15, "2026-11-13", TaskStatus::InProgress, None)];
        assert!(notices(&before, &quiet).is_empty());
        let noted = TaskEntry {
            rev: 2,
            changed: vec![TaskField::Note],
            note: Some("改说明".into()),
            ..judged.clone()
        };
        assert!(notices(&before, std::slice::from_ref(&noted)).is_empty());
        assert!(revised(&before, &[noted]).is_empty(), "a note is no substantive change");
        let moved = TaskEntry {
            rev: 2,
            changed: vec![TaskField::Deadline],
            substantive: true,
            prev: Some(PrevGoals {
                rev: 1,
                goals: judged.goals.clone(),
                deadline: day("2026-11-15"),
            }),
            deadline: day("2026-11-20"),
            status_rev: 2,
            ..judged
        };
        assert!(notices(&before, std::slice::from_ref(&moved)).is_empty());
        assert_eq!(revised(&before, std::slice::from_ref(&moved)), [12]);
        assert!(
            alerts(&before, &[moved]) && alerts(&before, &quiet),
            "a substantive change and a task gone alert the tab"
        );
        assert!(!alerts(&before, &before));
        // A task assigned and a task that ended: one notice each.
        let ended = reducing(15, "2026-11-13", TaskStatus::Achieved, Some(2));
        let after = vec![
            building(12),
            ended,
            reducing(16, "2026-11-10", TaskStatus::Missed, Some(1)),
            reducing(20, "2026-11-20", TaskStatus::InProgress, None),
        ];
        let kinds: Vec<(TaskNoticeKind, u64)> = notices(&before, &after).iter().map(|n| (n.kind, n.task_id)).collect();
        assert_eq!(
            kinds,
            [
                (TaskNoticeKind::Ended(TaskStatus::Achieved), 15),
                (TaskNoticeKind::Assigned, 20)
            ]
        );
        assert!(alerts(&before, &after));
        // A final task reopened and final again under a later status revision ends again.
        let reopened = TaskEntry {
            rev: 2,
            status_rev: 2,
            substantive: true,
            ..reducing(16, "2026-11-20", TaskStatus::Achieved, Some(3))
        };
        let kinds: Vec<TaskNoticeKind> = notices(&before, &[reopened]).iter().map(|n| n.kind).collect();
        assert_eq!(kinds, [TaskNoticeKind::Ended(TaskStatus::Achieved)]);
        let n = &notices(&[], &[building(12)])[0];
        assert_eq!(
            (n.label(), task_label("000001", None, None)),
            ("贵州茅台 (600519)".to_string(), "000001".to_string())
        );
        // The instrument master's name fills a blank one, never one the manager gave.
        assert_eq!(task_label("000001", None, Some("平安银行")), "平安银行 (000001)");
        assert_eq!(task_label("000001", Some(" "), Some("平安银行")), "平安银行 (000001)");
        assert_eq!(task_label("600519", Some("茅台"), Some("贵州茅台")), "茅台 (600519)");
    }

    #[test]
    fn the_alert_lasts_until_the_tab_opens_and_the_mark_until_it_is_left() {
        let mut s = TaskState::default();
        s.on_answer(answer(0, Some(tasks(vec![building(12)]))), NOW);
        let moved = TaskEntry {
            rev: 2,
            changed: vec![TaskField::Goals],
            substantive: true,
            status_rev: 2,
            ..building(12)
        };
        let a = s.on_answer(
            answer(
                0,
                Some(tasks(vec![
                    moved.clone(),
                    reducing(20, "2026-11-20", TaskStatus::InProgress, None),
                ])),
            ),
            NOW + 1,
        );
        assert_eq!(a.notices.iter().map(|n| n.task_id).collect::<Vec<_>>(), [20]);
        assert!(s.alert() && s.revised(12) && !s.revised(20));
        s.on_opened();
        assert!(!s.alert() && s.revised(12));
        s.on_left();
        assert!(!s.revised(12));
        // A task dropped from the list loses its mark.
        s.on_answer(answer(0, Some(tasks(vec![TaskEntry { rev: 3, ..moved }]))), NOW + 2);
        assert!(s.revised(12));
        s.on_answer(answer(0, Some(tasks(vec![]))), NOW + 3);
        assert!(!s.revised(12) && s.alert());
    }
}
