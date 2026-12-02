//! The tasks tab of the left panel: the account's tasks as cards, read-only.
//!
//! - **Status line**: why the last query brought no list (`任务服务暂不可用 (6003 …)`,
//!   `任务查询超时`), and the newest 08:00 evaluation day with the time the list was read. A server
//!   that does not provide tasks shows `服务器未提供任务功能` and nothing else; an empty list
//!   `暂无任务`.
//! - **A card per task in progress**, nearest deadline first: the symbol with its name as
//!   `贵州茅台 (600519)` (the task's name, else the instrument master's, the code alone without
//!   either; the task is never changed), a link that puts the symbol into the new order form
//!   ([`TradingApp::pick_symbol`]), so the chart follows it, and leaves this tab open; the status
//!   (`进行中`), `已修改` after a substantive change until the tab is left. Below the name the
//!   manager's note, then the deadline with its weekday and the calendar days left
//!   (`期限 11/20 (五) · 剩 3 天`). Each goal follows as a progress bar (green on light grey) over
//!   four rows, `目标` (`市值 ≥ 2,500,000.00`), `今日`, `当前` and `剩余`, the values right-aligned
//!   with their percentage of the goal in a column of their own
//!   ([`crate::model::tasks::goal_lines`]); `剩余` is green when met, red when not, `—` without a
//!   value. `已达标（待明日 08:00 确认）` follows when every goal is met live.
//! - **Finished**, under `已结束（7 天内）`, newest end first: one line per task with the same link,
//!   its status, its deadline and when it ended.
//!
//! Hovering the status gives the server's last 08:00 judgement with the figures it was made on,
//! the revision (`r2 · 11/12 10:05 修改（目标、期限）`), who created the task and the goals and
//! deadline before a substantive change. Hovering a current value gives it in full (`150 手（15,000
//! 股）`, `15,000 × 1710.00`, the average cost with every decimal), the other values their exact
//! value.

use egui::{vec2, Align, Color32, Frame, Layout, Rect, RichText, Sense, Ui};
use kunlun_client::{
    Describe, GoalChecks, GoalKind, Lang, Market, TaskDay, TaskEntry, TaskEval, TaskGoals, TaskStatus,
};

use super::{code_label, error, hint};
use crate::app::TradingApp;
use crate::i18n::{weekdays, Texts};
use crate::model::instruments::InstrumentBook;
use crate::model::money::grouped_int;
use crate::model::positions::{shanghai_day, PositionRow};
use crate::model::targets::signed_lots;
use crate::model::tasks::{
    cost_text, days_left, figures_of, goal_lines, met_pending, task_label, GoalLine, GoalValueText, TaskFailure,
    TaskFigures, CLOSED_SHOWN_DAYS,
};
use crate::model::timefmt::{date_minute, now_us, time_of_day};
use crate::theme;

/// Width of the percentage column of a goal's rows.
const PCT_WIDTH: f32 = 44.0;

/// Height of a goal's progress bar.
const BAR_HEIGHT: f32 = 6.0;

/// What every card reads.
struct CardEnv<'a> {
    t: &'static Texts,
    lang: Lang,
    tz: &'a str,
    today: Option<TaskDay>,
    /// Every row of the positions tab, or `None` while no positions answer is in
    rows: Option<&'a [PositionRow]>,
    /// The instrument master, for the name of a task without one
    instruments: &'a InstrumentBook,
}

impl CardEnv<'_> {
    /// `贵州茅台 (600519)`: the task's symbol with its own name, else the instrument master's.
    fn label(&self, e: &TaskEntry) -> String {
        task_label(&e.symbol, e.symbol_name.as_deref(), self.instruments.name(&e.symbol))
    }
}

/// Why the last query brought no list, as the tab says it.
pub(crate) fn failure_text(t: &Texts, failure: TaskFailure) -> String {
    match failure {
        TaskFailure::Status(code) => format!("{} ({})", t.task_unavailable, code_label(code)),
        TaskFailure::TimedOut => t.task_timed_out.to_string(),
        TaskFailure::Unreadable => t.task_unreadable.to_string(),
    }
}

/// `11/15` of a day.
fn month_day(d: TaskDay) -> String {
    let date = d.date();
    format!(
        "{:02}/{:02}",
        chrono::Datelike::month(&date),
        chrono::Datelike::day(&date)
    )
}

/// `11/12 10:05`: a time without its year in `tz`.
fn short_time(us: i64, tz: &str) -> String {
    let full = date_minute(u64::try_from(us).unwrap_or(0), tz);
    full.get(5..)
        .filter(|_| full.len() == 16)
        .map_or(full.clone(), str::to_string)
}

/// The list separator of `lang`.
fn separator(lang: Lang) -> &'static str {
    match lang {
        Lang::En => ", ",
        Lang::ZhCn => "、",
    }
}

/// The deadline line of a card: `期限 11/15 (日) · 剩 3 天`; the days left only while in progress
/// and today is known.
pub(crate) fn deadline_line(t: &Texts, lang: Lang, e: &TaskEntry, today: Option<TaskDay>) -> String {
    let weekday = weekdays(lang)[chrono::Datelike::weekday(&e.deadline.date()).num_days_from_monday() as usize];
    let mut line = format!("{} {} ({weekday})", t.task_deadline, month_day(e.deadline));
    if let Some(today) = today.filter(|_| !e.is_final()) {
        line.push_str(" · ");
        line.push_str(&t.task_days_left.replace("{n}", &days_left(e, today).to_string()));
    }
    line
}

/// `text` in the brackets of `lang`: `（r1）`, ` (r1)`.
fn bracketed(lang: Lang, text: &str) -> String {
    match lang {
        Lang::En => format!(" ({text})"),
        Lang::ZhCn => format!("（{text}）"),
    }
}

/// The goals as one line: `数量 ≥ 150、均价 ≤ 1650.00`.
pub(crate) fn goals_text(lang: Lang, market: Market, goals: &TaskGoals) -> String {
    let mut out = Vec::new();
    if let Some(g) = &goals.qty {
        let q = if market == Market::CnA {
            signed_lots(g.value)
        } else {
            grouped_int(g.value)
        };
        out.push(format!("{} {} {q}", GoalKind::Qty.describe(lang), g.cmp.symbol()));
    }
    if let Some(g) = &goals.value {
        out.push(format!(
            "{} {} {}",
            GoalKind::Value.describe(lang),
            g.cmp.symbol(),
            crate::model::money::grouped(g.value)
        ));
    }
    if let Some(g) = &goals.avg_cost {
        out.push(format!(
            "{} {} {}",
            GoalKind::AvgCost.describe(lang),
            g.cmp.symbol(),
            cost_text(market, g.value)
        ));
    }
    out.join(separator(lang))
}

/// The revision line: `r2 · 11/12 10:05 修改（目标、期限）`, or `r1 · 11/11 09:00 创建`.
pub(crate) fn revision_line(t: &Texts, lang: Lang, e: &TaskEntry, tz: &str) -> String {
    let time = short_time(e.rev_us, tz);
    if e.rev <= 1 || e.changed.is_empty() {
        return t
            .task_created
            .replace("{n}", &e.rev.to_string())
            .replace("{time}", &time);
    }
    let fields: Vec<&str> = e.changed.iter().map(|f| f.describe(lang)).collect();
    t.task_revision
        .replace("{n}", &e.rev.to_string())
        .replace("{time}", &time)
        .replace("{fields}", &fields.join(separator(lang)))
}

/// The judgement line: `08:00 判定 11/12（r1）：进行中，未达成 2 项`.
pub(crate) fn eval_line(t: &Texts, lang: Lang, j: &TaskEval) -> String {
    let mut line = format!(
        "{} {}{}{}{}",
        t.task_eval_line,
        month_day(j.day),
        bracketed(lang, &format!("r{}", j.rev)),
        t.colon,
        j.status.describe(lang)
    );
    let unmet = j.goals.unmet();
    if j.status == TaskStatus::InProgress && unmet > 0 {
        line.push_str(match lang {
            Lang::En => ", ",
            Lang::ZhCn => "，",
        });
        line.push_str(&t.task_eval_unmet.replace("{n}", &unmet.to_string()));
    }
    line
}

/// What the judgement was made on, one line each: the close it measured, the quantity, the price
/// and market value, the average cost, and whether it was late or its cost approximate.
fn eval_hover(t: &Texts, lang: Lang, market: Market, j: &TaskEval) -> String {
    let mut lines = Vec::new();
    if let Some(close) = j.close_day() {
        lines.push(t.task_eval_close.replace("{day}", &close.to_string()));
    }
    let lots = if market == Market::CnA {
        format!(
            " ({})",
            t.task_qty_tip
                .replace("{lots}", &signed_lots(j.qty))
                .replace("{shares}", &grouped_int(j.qty))
        )
    } else {
        String::new()
    };
    lines.push(format!("{} {}{lots}", GoalKind::Qty.describe(lang), grouped_int(j.qty)));
    if let Some(mark) = j.mark {
        lines.push(t.task_eval_mark.replace("{price}", &mark.to_string()));
    }
    if let Some(v) = j.value {
        lines.push(format!("{} {v}", GoalKind::Value.describe(lang)));
    }
    if let Some(c) = j.avg_cost {
        lines.push(format!("{} {c}", GoalKind::AvgCost.describe(lang)));
    }
    if !j.cost_exact {
        lines.push(t.task_eval_cost_approx.to_string());
    }
    if j.late {
        lines.push(t.task_eval_late.to_string());
    }
    lines.join("\n")
}

/// The hover of a task's status: the last 08:00 judgement with its figures, the revision, who
/// created the task and, after a substantive change, the goals and deadline before it.
pub(crate) fn status_hover(t: &Texts, lang: Lang, e: &TaskEntry, tz: &str) -> String {
    let mut lines = Vec::new();
    if let Some(j) = &e.last_eval {
        lines.push(eval_line(t, lang, j));
        lines.push(eval_hover(t, lang, e.market, j));
        lines.push(String::new());
    }
    lines.push(revision_line(t, lang, e, tz));
    lines.push(t.task_created_by.replace("{name}", &e.created_by));
    if let Some(p) = &e.prev {
        lines.push(
            t.task_prev
                .replace("{n}", &p.rev.to_string())
                .replace("{goals}", &goals_text(lang, e.market, &p.goals))
                .replace("{deadline}", &month_day(p.deadline)),
        );
    }
    lines.join("\n")
}

/// Colour of a status.
fn status_color(status: TaskStatus) -> Color32 {
    match status {
        TaskStatus::InProgress => theme::PENDING,
        TaskStatus::Achieved => theme::OK,
        TaskStatus::Missed => theme::WARN,
    }
}

/// Colour of what is left of a goal: green when met, red when not, grey without a value.
fn met_color(met: Option<bool>, has_left: bool) -> Color32 {
    match met {
        Some(true) => theme::OK,
        Some(false) if has_left => theme::WARN,
        _ => theme::HINT,
    }
}

/// A value of `kind` in full: an A-share quantity in lots and shares, any other exactly.
fn full_text(t: &Texts, market: Market, kind: GoalKind, v: &GoalValueText) -> String {
    match kind {
        GoalKind::Qty if market == Market::CnA => {
            t.task_qty_tip.replace("{lots}", &v.shown).replace("{shares}", &v.full)
        }
        _ => v.full.clone(),
    }
}

/// The hover of a current value: the quantity in lots and shares, the market value as its
/// product, the average cost in full.
fn now_hover(t: &Texts, e: &TaskEntry, line: &GoalLine, figures: Option<&TaskFigures>) -> String {
    let (qty, price) = figures.map_or((0, None), |f| (f.now.qty, f.price.map(|p| cost_text(e.market, p))));
    match (line.kind, &line.now) {
        (GoalKind::Value, Some(now)) => match price {
            Some(p) if qty != 0 => format!("{} × {p} = {}", grouped_int(qty), now.full),
            _ => now.full.clone(),
        },
        (kind, Some(now)) => full_text(t, e.market, kind, now),
        (GoalKind::Value, None) if figures.is_some() => t.task_no_price.to_string(),
        (GoalKind::AvgCost, None) if figures.is_some() => t.task_no_position.to_string(),
        (_, None) => String::new(),
    }
}

/// `21%`, or nothing.
fn pct_text(pct: Option<i64>) -> String {
    pct.map_or_else(String::new, |p| format!("{p}%"))
}

/// Draws the tab.
pub fn show(app: &mut TradingApp, ui: &mut Ui) {
    let t = app.t();
    let now = now_us();
    if !app.tasks.served() {
        hint(ui, t.task_off);
        return;
    }
    if let Some(f) = app.tasks.failure() {
        error(ui, failure_text(t, f));
    }
    let Some(list) = app.tasks.tasks() else {
        if app.tasks.failure().is_none() {
            hint(ui, t.task_loading);
        }
        return;
    };
    let tz = app.cfg.tz.clone();
    let mut status = Vec::new();
    if let Some(day) = list.header.last_eval_day {
        status.push(t.task_eval_header.replace("{day}", &day.to_string()));
    }
    if let Some(read) = app.tasks.read_us() {
        status.push(t.task_refreshed.replace("{time}", &time_of_day(read, &tz)));
    }
    if !status.is_empty() {
        hint(ui, status.join(" · "));
    }
    let all = app.positions.rows(&app.live, now, app.last_disconnect_us);
    let env = CardEnv {
        t,
        lang: app.lang,
        tz: &tz,
        today: shanghai_day(now).and_then(TaskDay::from_yyyymmdd),
        rows: app.positions.positions_known().then_some(all.as_slice()),
        instruments: &app.instruments,
    };
    let (open, closed) = (app.tasks.open(), app.tasks.closed(now));
    let mut picked: Option<String> = None;
    if open.is_empty() && closed.is_empty() {
        hint(ui, t.task_empty);
    }
    for e in &open {
        card(ui, &env, e, app.tasks.revised(e.task_id), &mut picked);
    }
    if !closed.is_empty() {
        ui.add_space(4.0);
        ui.label(RichText::new(t.task_closed_group.replace("{n}", &CLOSED_SHOWN_DAYS.to_string())).color(theme::HINT));
        for e in &closed {
            closed_row(ui, &env, e, &mut picked);
        }
    }
    if let Some(symbol) = picked {
        tracing::info!("gui.app: tasks.chart sym={symbol}");
        app.pick_symbol(symbol);
    }
}

/// The task's symbol with its name as a link; a click asks for the symbol in the order form.
fn symbol_link(ui: &mut Ui, env: &CardEnv, e: &TaskEntry, strong: bool, picked: &mut Option<String>) {
    let text = RichText::new(env.label(e));
    let link = ui.link(if strong { text.strong() } else { text });
    if link.clicked() {
        *picked = Some(e.symbol.clone());
    }
    link.on_hover_text(env.t.task_symbol_hint);
}

/// One card of a task in progress.
fn card(ui: &mut Ui, env: &CardEnv, e: &TaskEntry, revised: bool, picked: &mut Option<String>) {
    let t = env.t;
    let figures = env.rows.map(|rows| figures_of(rows, e, env.today));
    let lines = goal_lines(e, figures.as_ref());
    let checks: Option<GoalChecks> = figures.as_ref().map(|f| e.live_checks(&f.now));
    Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            symbol_link(ui, env, e, true, picked);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(e.status.describe(env.lang)).color(status_color(e.status)))
                    .on_hover_text(status_hover(t, env.lang, e, env.tz));
                if revised {
                    ui.label(RichText::new(t.task_changed_badge).small().color(theme::WARN));
                }
            });
        });
        if let Some(note) = &e.note {
            ui.label(RichText::new(note).small());
        }
        hint(ui, deadline_line(t, env.lang, e, env.today));
        if figures.is_none() {
            hint(ui, t.task_no_figures);
        }
        for line in &lines {
            goal_rows(ui, env, e, line, figures.as_ref());
        }
        if met_pending(e, checks.as_ref()) {
            ui.label(RichText::new(t.task_met_pending).small().color(theme::OK));
        }
    });
}

/// One goal of a card: its progress bar over the rows `目标`, `今日`, `当前`, `剩余`.
fn goal_rows(ui: &mut Ui, env: &CardEnv, e: &TaskEntry, line: &GoalLine, figures: Option<&TaskFigures>) {
    let t = env.t;
    let none = || t.none.to_string();
    ui.add_space(4.0);
    progress_bar(ui, line.fill);
    figure_row(ui, t.task_col_goal, None, None, |ui| {
        ui.monospace(&line.goal.shown)
            .on_hover_text(full_text(t, e.market, line.kind, &line.goal));
        ui.label(format!("{} {}", line.kind.describe(env.lang), line.cmp.symbol()));
    });
    figure_row(ui, t.task_col_today, line.today_pct, None, |ui| {
        let shown = ui.monospace(line.today.as_ref().map_or_else(none, |v| v.shown.clone()));
        if let Some(v) = &line.today {
            shown.on_hover_text(full_text(t, e.market, line.kind, v));
        }
    });
    figure_row(ui, t.task_col_now, line.now_pct, None, |ui| {
        let shown = ui.monospace(line.now.as_ref().map_or_else(none, |v| v.shown.clone()));
        let tip = now_hover(t, e, line, figures);
        if !tip.is_empty() {
            shown.on_hover_text(tip);
        }
    });
    let color = met_color(line.met, line.left.is_some());
    figure_row(ui, t.task_col_left, line.left_pct, Some(color), |ui| {
        let shown = ui.label(
            RichText::new(line.left.as_ref().map_or_else(none, |v| v.shown.clone()))
                .monospace()
                .color(color),
        );
        if let Some(v) = &line.left {
            shown.on_hover_text(full_text(t, e.market, line.kind, v));
        }
    });
}

/// A goal's progress bar: the card's width, `fill` of it green on light grey.
fn progress_bar(ui: &mut Ui, fill: Option<f32>) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), BAR_HEIGHT), Sense::hover());
    let radius = BAR_HEIGHT / 2.0;
    ui.painter().rect_filled(rect, radius, theme::PROGRESS_BG);
    if let Some(f) = fill.filter(|f| *f > 0.0) {
        let done = Rect::from_min_size(rect.min, vec2(rect.width() * f.min(1.0), rect.height()));
        ui.painter().rect_filled(done, radius, theme::OK);
    }
}

/// One row of a goal: `label` at the left, then what `value` draws right-aligned (right to left)
/// and the percentage `pct` in a column of its own at the right edge, in `color` when given.
fn figure_row(ui: &mut Ui, label: &str, pct: Option<i64>, color: Option<Color32>, value: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).color(theme::HINT));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let size = vec2(PCT_WIDTH, ui.spacing().interact_size.y);
            ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
                ui.set_min_width(PCT_WIDTH);
                let text = RichText::new(pct_text(pct)).monospace();
                ui.label(match color {
                    Some(c) => text.color(c),
                    None => text,
                });
            });
            value(ui);
        });
    });
}

/// One line of a finished task: the symbol's link, its status, its deadline and when it ended.
fn closed_row(ui: &mut Ui, env: &CardEnv, e: &TaskEntry, picked: &mut Option<String>) {
    let t = env.t;
    ui.horizontal(|ui| {
        symbol_link(ui, env, e, false, picked);
        ui.label(RichText::new(e.status.describe(env.lang)).color(status_color(e.status)))
            .on_hover_text(status_hover(t, env.lang, e, env.tz));
        let mut text = format!("{} {}", t.task_deadline, month_day(e.deadline));
        if let Some(end) = e.ended_us {
            text.push_str(" · ");
            text.push_str(&t.task_ended.replace("{time}", &short_time(end, env.tz)));
        }
        hint(ui, text);
    });
}

#[cfg(test)]
mod tests {
    use kunlun_client::{GoalCheck, PrevGoals, TaskField};

    use super::*;
    use crate::i18n::{EN, ZH_CN};
    use crate::model::tasks::tests::{building, day};

    #[test]
    fn the_card_lines_name_the_deadline_the_revision_and_the_judgement() {
        let e = building(12);
        // 2026-11-15 is a Sunday; on 11-12 three calendar days are left.
        assert_eq!(
            deadline_line(&ZH_CN, Lang::ZhCn, &e, Some(day("2026-11-12"))),
            "期限 11/15 (日) · 剩 3 天"
        );
        assert_eq!(deadline_line(&EN, Lang::En, &e, None), "Deadline 11/15 (Sun)");
        let friday = TaskEntry {
            deadline: day("2026-11-20"),
            ..building(12)
        };
        assert_eq!(deadline_line(&ZH_CN, Lang::ZhCn, &friday, None), "期限 11/20 (五)");
        let done = TaskEntry {
            status: TaskStatus::Achieved,
            last_trading_day: None,
            ..building(12)
        };
        assert_eq!(
            deadline_line(&ZH_CN, Lang::ZhCn, &done, Some(day("2026-11-12"))),
            "期限 11/15 (日)",
            "no days left once final"
        );
        // 2026-11-11 12:00 and 2026-11-12 10:05 Shanghai.
        assert_eq!(
            revision_line(&ZH_CN, Lang::ZhCn, &e, "Asia/Shanghai"),
            "r1 · 11/11 12:00 创建"
        );
        let moved = TaskEntry {
            rev: 2,
            rev_us: 1_794_449_100_000_000,
            changed: vec![TaskField::Goals, TaskField::Deadline],
            substantive: true,
            prev: Some(PrevGoals {
                rev: 1,
                goals: e.goals.clone(),
                deadline: day("2026-11-13"),
            }),
            ..building(12)
        };
        assert_eq!(
            revision_line(&ZH_CN, Lang::ZhCn, &moved, "Asia/Shanghai"),
            "r2 · 11/12 10:05 修改（目标、期限）"
        );
        assert_eq!(
            revision_line(&EN, Lang::En, &moved, "Asia/Shanghai"),
            "r2 · changed 11/12 10:05 (Goals, Deadline)"
        );
        assert_eq!(
            goals_text(Lang::ZhCn, Market::CnA, &e.goals),
            "数量 ≥ 200、市值 ≥ 30,000,000.00、均价 ≤ 1650.00"
        );
        let j = TaskEval {
            day: day("2026-11-12"),
            rev: 1,
            at_us: 1,
            basis: Default::default(),
            status: TaskStatus::InProgress,
            late: true,
            cost_exact: false,
            qty: 12_000,
            value: Some("20400000".parse().unwrap()),
            avg_cost: Some("1630.407500".parse().unwrap()),
            mark: Some("1700.00".parse().unwrap()),
            mark_kind: kunlun_client::MarkKind::PrevClose,
            mark_ts_us: 0,
            goals: GoalChecks {
                qty: Some(GoalCheck {
                    diff: Some(8_000),
                    met: false,
                }),
                value: Some(GoalCheck {
                    diff: Some("9600000".parse().unwrap()),
                    met: false,
                }),
                avg_cost: Some(GoalCheck {
                    diff: Some("19.592500".parse().unwrap()),
                    met: true,
                }),
            },
        };
        assert_eq!(
            eval_line(&ZH_CN, Lang::ZhCn, &j),
            "08:00 判定 11/12（r1）：进行中，未达成 2 项"
        );
        let hover = eval_hover(&ZH_CN, Lang::ZhCn, Market::CnA, &j);
        assert_eq!(hover.lines().next(), Some("收盘日 2026-11-11"));
        assert!(
            hover.contains("数量 12,000 (120 手（12,000 股）)") && hover.contains("昨收 1700.00"),
            "{hover}"
        );
        assert!(
            hover.contains(ZH_CN.task_eval_cost_approx) && hover.contains(ZH_CN.task_eval_late),
            "{hover}"
        );
        let met = TaskEval {
            status: TaskStatus::Achieved,
            ..j.clone()
        };
        assert_eq!(eval_line(&EN, Lang::En, &met), "08:00 judgement 11/12 (r1): Achieved");
        // The status's hover carries the judgement, the revision, the creator and the goals before.
        let judged = TaskEntry {
            last_eval: Some(j),
            ..moved
        };
        let hover = status_hover(&ZH_CN, Lang::ZhCn, &judged, "Asia/Shanghai");
        let lines: Vec<&str> = hover.lines().collect();
        assert_eq!(lines.first(), Some(&"08:00 判定 11/12（r1）：进行中，未达成 2 项"));
        assert!(
            lines.contains(&"r2 · 11/12 10:05 修改（目标、期限）") && lines.contains(&"创建人 mgr_a001"),
            "{hover}"
        );
        assert_eq!(
            lines.last(),
            Some(&"上一版 r1：数量 ≥ 200、市值 ≥ 30,000,000.00、均价 ≤ 1650.00，期限 11/13")
        );
        assert_eq!(
            status_hover(&ZH_CN, Lang::ZhCn, &e, "Asia/Shanghai"),
            "r1 · 11/11 12:00 创建\n创建人 mgr_a001"
        );
        assert_eq!(
            failure_text(&ZH_CN, TaskFailure::Status(6003)),
            "任务服务暂不可用 (6003 downstream_unavailable)"
        );
        assert_eq!(failure_text(&ZH_CN, TaskFailure::TimedOut), "任务查询超时");
        assert_eq!(
            (pct_text(Some(21)), pct_text(Some(-10)), pct_text(None)),
            ("21%".to_string(), "-10%".to_string(), String::new())
        );
    }
}
