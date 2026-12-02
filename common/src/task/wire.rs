//! Query kind 11 [`Tasks`](crate::wire::client::QueryKind::Tasks): the account's tasks, answered by
//! kunlun-account from the `trading` view it applied; and the text of notification kind 7
//! [`TaskChanged`](crate::wire::client::NotificationKind::TaskChanged).
//!
//! # Answer body (body kind 10)
//!
//! A `QueryResponse` with body kind 10 carries, like body kinds 3–9, `[u32 count][u8 amount_scale]`
//! and then `count` items; an answer may span several frames ([`Tasks::answer`]). Every item
//! starts with its kind and the length of what follows:
//!
//! ```text
//! item    [u8 item_kind][u16 len][len bytes]
//! Header  item_kind 1: [u64 generation][i64 published_us][u32 last_eval_day]               20 bytes
//! Task    item_kind 2: [u64 task_id][u32 rev][i64 rev_us][u8 changed_mask][u8 substantive]
//!                      [u8 market][str8 symbol][str8 symbol_name][3B ccy]
//!                      [u32 deadline][u32 last_trading_day][u8 status][u32 status_rev][u32 judged_from]
//!                      [i64 assigned_us][i64 ended_us][str8 created_by]
//!                      [goals][eval][str16 note]                           211 + S + M + C + N bytes
//! Prev    item_kind 3: [u64 task_id][u32 rev][u32 deadline][goals]                           53 bytes
//!
//! goals   [u8 goal_mask][u8 qty_cmp][i64 qty][u8 value_cmp][i128 value][u8 cost_cmp][price cost]      37 bytes
//! eval    [u32 day][u32 rev][i64 at_us][u8 basis][u8 status][u8 late][u8 cost_exact]
//!         [i64 qty][u8 has_value][i128 value][opt_price avg_cost][opt_price mark][u8 mark_kind][i64 mark_ts_us]
//!         [u8 check_mask][u8 met_mask][u8 diff_mask][i64 qty_diff][i128 value_diff][price cost_diff]  110 bytes
//! ```
//!
//! - Integers are big-endian; `i128` amounts carry `amount_scale` decimal places (writers use
//!   [`AMOUNT_SCALE`](crate::position::AMOUNT_SCALE), readers rescale exactly as for body kinds
//!   3–9); `price` is `[i64 mantissa][u8 scale]` and `opt_price` `[u8 present][price]`, all zero
//!   when absent; days are `YYYYMMDD`, 0 when absent.
//! - A reader skips an item of a kind it does not know, and ignores bytes of a known item beyond
//!   the fields it knows. A writer sends the one Header first, then every Task, each followed by
//!   its Prev when it has one; a reader attaches a Prev to the Task of its `task_id`.
//! - Header: `generation` and `published_us` of the `trading` view the answer comes from (0
//!   before the first one); `last_eval_day` the newest evaluation day among the tasks (0: none).
//! - Task (one per assignment of the account the view carries, [`TaskEntry`]): `changed_mask`
//!   is the [`TaskField`](super::TaskField) bits of the current revision; `market` 1 FX, 2
//!   A-shares; `status` 0 `in_progress`, 1 `achieved`, 2 `missed`; empty `symbol_name`, empty
//!   `note`, `ended_us` 0 and `last_trading_day` 0 are absent.
//! - goals: `goal_mask` bit 0 quantity, bit 1 market value, bit 2 average cost; a `cmp` is 1
//!   `gte` or 2 `lte` for a goal in the mask, and the fields of a goal outside it are zero.
//! - eval (the newest daily judgement, [`TaskEval`]; `day` 0 and the rest zero when there is
//!   none): `basis` 1 `day_open`; `status` as above; `has_value` 0 for a position without a
//!   price; `mark_kind` as in body kind 3; `check_mask` the goals of revision `rev` that were
//!   checked, `met_mask` those met, `diff_mask` those with a difference.
//!
//! The account service answers with status 4004 when it does not apply directory views.

use super::{
    EvalBasis, Goal, GoalCheck, GoalChecks, GoalCmp, GoalKind, PrevGoals, TaskDay, TaskEntry, TaskEval, TaskField,
    TaskGoals, TaskStatus,
};
use crate::market::Price;
use crate::position::wire::{
    get_amount, get_bool, get_ccy, get_market, put_amount, put_ccy, scale_factor, split_answer, AnswerItem,
};
use crate::position::{Amount, MarkKind};
use crate::wire::client::{Notification, NotificationKind, QueryBody, QueryResponse};
use crate::wire::codec::{Reader, WireError, WriteExt, OPT_PRICE_LEN};

/// Item kind of a [`TasksHeader`].
pub const ITEM_HEADER: u8 = 1;
/// Item kind of a task ([`TaskEntry`] without its `prev`).
pub const ITEM_TASK: u8 = 2;
/// Item kind of the previous goals of a task ([`PrevGoals`]).
pub const ITEM_PREV: u8 = 3;
/// Bytes before an item's fields: kind and length.
pub const ITEM_PREFIX_LEN: usize = 3;
/// Bytes of a header's fields.
pub const HEADER_LEN: usize = 8 + 8 + 4;
/// Bytes of a goals block.
pub const GOALS_LEN: usize = 1 + (1 + 8) + (1 + 16) + (1 + PRICE_LEN);
/// Bytes of an eval block.
pub const EVAL_LEN: usize =
    (4 + 4 + 8 + 1 + 1 + 1 + 1) + (8 + 1 + 16 + OPT_PRICE_LEN * 2 + 1 + 8) + (1 + 1 + 1 + 8 + 16 + PRICE_LEN);
/// Bytes of a task's fields without the characters of its symbol, symbol name, creator and note.
pub const TASK_FIXED_LEN: usize =
    (8 + 4 + 8 + 1 + 1) + (1 + 1 + 1 + 3) + (4 + 4 + 1 + 4 + 4) + (8 + 8 + 1) + GOALS_LEN + EVAL_LEN + 2;
/// Bytes of a previous-goals item's fields.
pub const PREV_LEN: usize = 8 + 4 + 4 + GOALS_LEN;

/// Bytes of a price: mantissa and scale.
const PRICE_LEN: usize = 9;

/// The answer's header: the `trading` view it comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TasksHeader {
    /// Generation of the applied `trading` view (0 before the first one).
    pub generation: u64,
    /// Publication time of that view (0 before the first one).
    pub published_us: i64,
    /// Newest evaluation day among the tasks.
    pub last_eval_day: Option<TaskDay>,
}

/// One item of a body kind 10 answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TasksItem {
    /// The header (exactly one per answer).
    Header(TasksHeader),
    /// A task; its `prev` travels as a separate [`TasksItem::Prev`].
    Task(Box<TaskEntry>),
    /// The goals and deadline before the current revision of task `task_id`.
    Prev {
        /// Task.
        task_id: u64,
        /// Its previous goals and deadline.
        prev: PrevGoals,
    },
}

fn put_day(out: &mut Vec<u8>, day: Option<TaskDay>) {
    out.put_u32(day.map_or(0, TaskDay::yyyymmdd));
}

fn get_opt_day(r: &mut Reader<'_>, field: &'static str) -> Result<Option<TaskDay>, WireError> {
    match r.u32()? {
        0 => Ok(None),
        v => TaskDay::from_yyyymmdd(v)
            .map(Some)
            .ok_or_else(|| WireError::invalid(field, format!("{v} is not a YYYYMMDD day"))),
    }
}

fn get_day(r: &mut Reader<'_>, field: &'static str) -> Result<TaskDay, WireError> {
    get_opt_day(r, field)?.ok_or_else(|| WireError::invalid(field, "a day is required"))
}

fn put_opt_text(out: &mut Vec<u8>, field: &'static str, s: Option<&str>, long: bool) -> Result<(), WireError> {
    if long {
        out.put_str_u16(field, s.unwrap_or(""))
    } else {
        out.put_str_u8(field, s.unwrap_or(""))
    }
}

fn none_if_empty(s: String) -> Option<String> {
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn put_cmp<V>(out: &mut Vec<u8>, goal: Option<&Goal<V>>) {
    out.put_u8(goal.map_or(0, |g| g.cmp.as_u8()));
}

fn get_cmp(r: &mut Reader<'_>, present: bool, field: &'static str) -> Result<Option<GoalCmp>, WireError> {
    let raw = r.u8()?;
    if !present {
        return Ok(None);
    }
    GoalCmp::from_u8(raw)
        .map(Some)
        .ok_or_else(|| WireError::invalid(field, format!("unknown goal direction {raw}")))
}

fn put_price(out: &mut Vec<u8>, p: Option<Price>) {
    let p = p.unwrap_or(Price::ZERO);
    out.put_price(&p);
}

fn put_goals(out: &mut Vec<u8>, g: &TaskGoals) {
    out.put_u8(g.mask());
    put_cmp(out, g.qty.as_ref());
    out.put_i64(g.qty.map_or(0, |q| q.value));
    put_cmp(out, g.value.as_ref());
    put_amount(out, g.value.map_or(Amount::ZERO, |v| v.value));
    put_cmp(out, g.avg_cost.as_ref());
    put_price(out, g.avg_cost.map(|c| c.value));
}

fn get_goals(r: &mut Reader<'_>, factor: i128) -> Result<TaskGoals, WireError> {
    let mask = r.u8()?;
    let has = |k: GoalKind| mask & k.bit() != 0;
    let qty_cmp = get_cmp(r, has(GoalKind::Qty), "qty_cmp")?;
    let qty = r.i64()?;
    let value_cmp = get_cmp(r, has(GoalKind::Value), "value_cmp")?;
    let value = get_amount(r, factor)?;
    let cost_cmp = get_cmp(r, has(GoalKind::AvgCost), "cost_cmp")?;
    let cost = r.price("cost_goal")?;
    Ok(TaskGoals {
        qty: qty_cmp.map(|c| Goal::new(c, qty)),
        value: value_cmp.map(|c| Goal::new(c, value)),
        avg_cost: cost_cmp.map(|c| Goal::new(c, cost)),
    })
}

fn put_eval(out: &mut Vec<u8>, e: Option<&TaskEval>) {
    let Some(e) = e else {
        out.extend_from_slice(&[0u8; EVAL_LEN]);
        return;
    };
    out.put_u32(e.day.yyyymmdd());
    out.put_u32(e.rev);
    out.put_i64(e.at_us);
    out.put_u8(e.basis.as_u8());
    out.put_u8(e.status.as_u8());
    out.put_u8(u8::from(e.late));
    out.put_u8(u8::from(e.cost_exact));
    out.put_i64(e.qty);
    out.put_u8(u8::from(e.value.is_some()));
    put_amount(out, e.value.unwrap_or(Amount::ZERO));
    out.put_opt_price(e.avg_cost);
    out.put_opt_price(e.mark);
    out.put_u8(e.mark_kind.as_u8());
    out.put_i64(e.mark_ts_us);
    let g = &e.goals;
    out.put_u8(g.mask());
    out.put_u8(g.met_mask());
    let mut diff_mask = 0;
    if g.qty.is_some_and(|c| c.diff.is_some()) {
        diff_mask |= GoalKind::Qty.bit();
    }
    if g.value.is_some_and(|c| c.diff.is_some()) {
        diff_mask |= GoalKind::Value.bit();
    }
    if g.avg_cost.is_some_and(|c| c.diff.is_some()) {
        diff_mask |= GoalKind::AvgCost.bit();
    }
    out.put_u8(diff_mask);
    out.put_i64(g.qty.and_then(|c| c.diff).unwrap_or(0));
    put_amount(out, g.value.and_then(|c| c.diff).unwrap_or(Amount::ZERO));
    put_price(out, g.avg_cost.and_then(|c| c.diff));
}

fn get_eval(r: &mut Reader<'_>, factor: i128) -> Result<Option<TaskEval>, WireError> {
    let Some(day) = get_opt_day(r, "eval_day")? else {
        r.bytes(EVAL_LEN - 4)?;
        return Ok(None);
    };
    let rev = r.u32()?;
    let at_us = r.i64()?;
    let raw_basis = r.u8()?;
    let basis = EvalBasis::from_u8(raw_basis)
        .ok_or_else(|| WireError::invalid("eval_basis", format!("unknown evaluation basis {raw_basis}")))?;
    let status = get_status(r, "eval_status")?;
    let late = get_bool(r, "eval_late")?;
    let cost_exact = get_bool(r, "eval_cost_exact")?;
    let qty = r.i64()?;
    let has_value = get_bool(r, "eval_has_value")?;
    let raw_value = get_amount(r, factor)?;
    let avg_cost = r.opt_price("eval_avg_cost")?;
    let mark = r.opt_price("eval_mark")?;
    let raw_kind = r.u8()?;
    let mark_kind = MarkKind::from_u8(raw_kind)
        .ok_or_else(|| WireError::invalid("eval_mark_kind", format!("unknown mark kind {raw_kind}")))?;
    let mark_ts_us = r.i64()?;
    let (check_mask, met_mask, diff_mask) = (r.u8()?, r.u8()?, r.u8()?);
    let qty_diff = r.i64()?;
    let value_diff = get_amount(r, factor)?;
    let cost_diff = r.price("eval_cost_diff")?;
    let check = |k: GoalKind| check_mask & k.bit() != 0;
    let met = |k: GoalKind| met_mask & k.bit() != 0;
    let diff = |k: GoalKind| diff_mask & k.bit() != 0;
    let goals = GoalChecks {
        qty: check(GoalKind::Qty).then(|| GoalCheck {
            diff: diff(GoalKind::Qty).then_some(qty_diff),
            met: met(GoalKind::Qty),
        }),
        value: check(GoalKind::Value).then(|| GoalCheck {
            diff: diff(GoalKind::Value).then_some(value_diff),
            met: met(GoalKind::Value),
        }),
        avg_cost: check(GoalKind::AvgCost).then(|| GoalCheck {
            diff: diff(GoalKind::AvgCost).then_some(cost_diff),
            met: met(GoalKind::AvgCost),
        }),
    };
    Ok(Some(TaskEval {
        day,
        rev,
        at_us,
        basis,
        status,
        late,
        cost_exact,
        qty,
        value: has_value.then_some(raw_value),
        avg_cost,
        mark,
        mark_kind,
        mark_ts_us,
        goals,
    }))
}

fn get_status(r: &mut Reader<'_>, field: &'static str) -> Result<TaskStatus, WireError> {
    let v = r.u8()?;
    TaskStatus::from_u8(v).ok_or_else(|| WireError::invalid(field, format!("unknown task status {v}")))
}

impl TasksItem {
    /// Item kind on the wire.
    pub const fn kind(&self) -> u8 {
        match self {
            TasksItem::Header(_) => ITEM_HEADER,
            TasksItem::Task(_) => ITEM_TASK,
            TasksItem::Prev { .. } => ITEM_PREV,
        }
    }

    fn body_len(&self) -> usize {
        match self {
            TasksItem::Header(_) => HEADER_LEN,
            TasksItem::Task(t) => {
                TASK_FIXED_LEN
                    + t.symbol.len()
                    + t.symbol_name.as_ref().map_or(0, String::len)
                    + t.created_by.len()
                    + t.note.as_ref().map_or(0, String::len)
            }
            TasksItem::Prev { .. } => PREV_LEN,
        }
    }

    fn encode_body(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        match self {
            TasksItem::Header(h) => {
                out.put_u64(h.generation);
                out.put_i64(h.published_us);
                put_day(out, h.last_eval_day);
            }
            TasksItem::Task(t) => {
                out.put_u64(t.task_id);
                out.put_u32(t.rev);
                out.put_i64(t.rev_us);
                out.put_u8(TaskField::mask(&t.changed));
                out.put_u8(u8::from(t.substantive));
                out.put_u8(t.market.as_u8());
                out.put_str_u8("symbol", &t.symbol)?;
                put_opt_text(out, "symbol_name", t.symbol_name.as_deref(), false)?;
                put_ccy(out, t.ccy);
                out.put_u32(t.deadline.yyyymmdd());
                put_day(out, t.last_trading_day);
                out.put_u8(t.status.as_u8());
                out.put_u32(t.status_rev);
                out.put_u32(t.judged_from.yyyymmdd());
                out.put_i64(t.assigned_us);
                out.put_i64(t.ended_us.unwrap_or(0));
                out.put_str_u8("created_by", &t.created_by)?;
                put_goals(out, &t.goals);
                put_eval(out, t.last_eval.as_ref());
                put_opt_text(out, "note", t.note.as_deref(), true)?;
            }
            TasksItem::Prev { task_id, prev } => {
                out.put_u64(*task_id);
                out.put_u32(prev.rev);
                out.put_u32(prev.deadline.yyyymmdd());
                put_goals(out, &prev.goals);
            }
        }
        Ok(())
    }

    /// Decode the fields of an item of `kind` from its body; bytes after the known fields are
    /// ignored. `None` for a kind this version does not know.
    fn decode_body(kind: u8, r: &mut Reader<'_>, factor: i128) -> Result<Option<Self>, WireError> {
        let item = match kind {
            ITEM_HEADER => TasksItem::Header(TasksHeader {
                generation: r.u64()?,
                published_us: r.i64()?,
                last_eval_day: get_opt_day(r, "last_eval_day")?,
            }),
            ITEM_TASK => {
                let task_id = r.u64()?;
                let rev = r.u32()?;
                let rev_us = r.i64()?;
                let changed = TaskField::from_mask(r.u8()?);
                let substantive = get_bool(r, "substantive")?;
                let market = get_market(r)?;
                let symbol = r.symbol()?;
                let symbol_name = none_if_empty(r.str_u8("symbol_name")?);
                let ccy = get_ccy(r)?;
                let deadline = get_day(r, "deadline")?;
                let last_trading_day = get_opt_day(r, "last_trading_day")?;
                let status = get_status(r, "status")?;
                let status_rev = r.u32()?;
                let judged_from = get_day(r, "judged_from")?;
                let assigned_us = r.i64()?;
                let ended_us = match r.i64()? {
                    0 => None,
                    v => Some(v),
                };
                let created_by = r.str_u8("created_by")?;
                let goals = get_goals(r, factor)?;
                let last_eval = get_eval(r, factor)?;
                let note = none_if_empty(r.str_u16("note")?);
                TasksItem::Task(Box::new(TaskEntry {
                    task_id,
                    rev,
                    rev_us,
                    changed,
                    substantive,
                    market,
                    symbol,
                    symbol_name,
                    ccy,
                    goals,
                    prev: None,
                    deadline,
                    last_trading_day,
                    note,
                    status,
                    status_rev,
                    judged_from,
                    assigned_us,
                    ended_us,
                    created_by,
                    last_eval,
                }))
            }
            ITEM_PREV => {
                let task_id = r.u64()?;
                let rev = r.u32()?;
                let deadline = get_day(r, "prev_deadline")?;
                TasksItem::Prev {
                    task_id,
                    prev: PrevGoals {
                        rev,
                        goals: get_goals(r, factor)?,
                        deadline,
                    },
                }
            }
            _ => {
                return Ok(None);
            }
        };
        Ok(Some(item))
    }
}

/// Read one `[u8 item_kind][u16 len][len bytes]`; `None` for an item kind this version skips.
fn read_item(r: &mut Reader<'_>, factor: i128) -> Result<Option<TasksItem>, WireError> {
    let kind = r.u8()?;
    let len = usize::from(r.u16()?);
    let mut body = Reader::new(r.bytes(len)?);
    TasksItem::decode_body(kind, &mut body, factor)
}

impl AnswerItem for TasksItem {
    fn encoded_len(&self) -> usize {
        ITEM_PREFIX_LEN + self.body_len()
    }

    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        let len = self.body_len();
        let len16 = u16::try_from(len).map_err(|_| WireError::TooLong {
            field: "tasks_item",
            max: usize::from(u16::MAX),
            actual: len,
        })?;
        out.put_u8(self.kind());
        out.put_u16(len16);
        let start = out.len();
        self.encode_body(out)?;
        debug_assert_eq!(out.len() - start, len, "item length matches its fields");
        Ok(())
    }

    /// One item; an item kind this version does not know is an error here (reading a whole body
    /// skips such items instead).
    fn decode(r: &mut Reader<'_>, factor: i128) -> Result<Self, WireError> {
        let kind = r.u8()?;
        let len = usize::from(r.u16()?);
        let mut body = Reader::new(r.bytes(len)?);
        TasksItem::decode_body(kind, &mut body, factor)?
            .ok_or_else(|| WireError::invalid("item_kind", format!("unknown tasks item kind {kind}")))
    }
}

/// Read `[u8 amount_scale]` and `count` items of a body kind 10 answer, skipping item kinds this
/// version does not know.
pub(crate) fn decode_items(r: &mut Reader<'_>, count: usize) -> Result<Vec<TasksItem>, WireError> {
    let factor = scale_factor(r.u8()?)?;
    let mut items = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        if let Some(it) = read_item(r, factor)? {
            items.push(it);
        }
    }
    Ok(items)
}

/// The account's tasks: the answer of query kind 11, assembled from the items of every part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tasks {
    /// Header.
    pub header: TasksHeader,
    /// The tasks, each with its `prev`.
    pub entries: Vec<TaskEntry>,
}

impl Tasks {
    /// The items in the order a writer sends them: the header, then every task followed by its
    /// previous goals when it has them.
    pub fn into_items(self) -> Vec<TasksItem> {
        let mut items = Vec::with_capacity(1 + self.entries.len());
        items.push(TasksItem::Header(self.header));
        for mut e in self.entries {
            let prev = e.prev.take();
            let task_id = e.task_id;
            items.push(TasksItem::Task(Box::new(e)));
            if let Some(prev) = prev {
                items.push(TasksItem::Prev { task_id, prev });
            }
        }
        items
    }

    /// The tasks of the items of every part of an answer, in any order: exactly one header,
    /// every previous-goals item naming a task of the answer.
    pub fn from_items(items: impl IntoIterator<Item = TasksItem>) -> Result<Self, WireError> {
        let mut header = None;
        let mut entries: Vec<TaskEntry> = Vec::new();
        let mut prevs = Vec::new();
        for it in items {
            match it {
                TasksItem::Header(h) => {
                    if header.replace(h).is_some() {
                        return Err(WireError::invalid("tasks", "more than one header"));
                    }
                }
                TasksItem::Task(t) => entries.push(*t),
                TasksItem::Prev { task_id, prev } => prevs.push((task_id, prev)),
            }
        }
        for (task_id, prev) in prevs {
            let entry = entries.iter_mut().find(|e| e.task_id == task_id).ok_or_else(|| {
                WireError::invalid(
                    "tasks",
                    format!("previous goals of task {task_id}, which the answer does not hold"),
                )
            })?;
            entry.prev = Some(prev);
        }
        let header = header.ok_or_else(|| WireError::invalid("tasks", "no header"))?;
        Ok(Tasks { header, entries })
    }

    /// The answer parts of request `request_id`, each within one client frame; the last has
    /// `is_last` set.
    pub fn answer(self, request_id: u32) -> Vec<QueryResponse> {
        split_answer(request_id, self.into_items(), QueryBody::Tasks)
    }

    /// The entry of task `task_id`.
    pub fn entry(&self, task_id: u64) -> Option<&TaskEntry> {
        self.entries.iter().find(|e| e.task_id == task_id)
    }
}

/// The text of notification kind 7: `tasks changed generation=1234 ids=12,15`.
///
/// The account service sends it to every session of an account whose tasks changed (a task
/// added, a new revision, a status, a new judgement, or a task gone) when it applies a `trading`
/// view; `ids` lists the tasks concerned. A client reads query kind 11 again. Readers ignore
/// further `key=value` words.
///
/// ```
/// use kunlun_common::task::TaskChanged;
///
/// let c = TaskChanged { generation: 1234, ids: vec![12, 15] };
/// assert_eq!(c.text(), "tasks changed generation=1234 ids=12,15");
/// assert_eq!(TaskChanged::parse(&c.text()), Some(c));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskChanged {
    /// Generation of the `trading` view applied.
    pub generation: u64,
    /// Tasks whose entries changed, ascending.
    pub ids: Vec<u64>,
}

impl TaskChanged {
    /// Leading words of the text.
    pub const PREFIX: &'static str = "tasks changed";

    /// The text.
    pub fn text(&self) -> String {
        let ids: Vec<String> = self.ids.iter().map(ToString::to_string).collect();
        format!("{} generation={} ids={}", Self::PREFIX, self.generation, ids.join(","))
    }

    /// The generation and tasks of a text; `None` when it is not a task change text. Without
    /// `ids` the list is empty.
    pub fn parse(text: &str) -> Option<Self> {
        let rest = text.strip_prefix(Self::PREFIX)?;
        let (mut generation, mut ids) = (None, Vec::new());
        for word in rest.split_whitespace() {
            match word.split_once('=') {
                Some(("generation", v)) => generation = Some(v.parse().ok()?),
                Some(("ids", "")) => {}
                Some(("ids", v)) => {
                    ids = v.split(',').map(str::parse).collect::<Result<_, _>>().ok()?;
                }
                _ => {}
            }
        }
        Some(TaskChanged {
            generation: generation?,
            ids,
        })
    }

    /// The notification (kind 7, no market) at `ts_ms`.
    pub fn notification(&self, ts_ms: u64) -> Notification {
        Notification {
            kind: NotificationKind::TaskChanged as u16,
            market: None,
            ts_ms,
            text: self.text(),
        }
    }
}
