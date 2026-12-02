//! Plan tab: what the account plans to do and what it may do today. Every position held, every
//! symbol with a trading target and every symbol of the account's risk plan, held or not, with the
//! risk control's figures (today's limits, which refuse orders, [`crate::model::risk`]) beside the
//! target measured against the day's fills and the working orders (a plan, which refuses nothing,
//! [`crate::model::targets`]).
//!
//! At the very top `设置` picks the columns the table shows ([`super::columns`]); the instrument
//! always shows, and the risk columns are listed also while no risk plan is shown. `导出` right of
//! it copies or saves the table as it is shown, with its notes, without the actions and `＋目标`
//! ([`export_sheet`], [`super::export`]). Below it the tab
//! says why the last positions answer brought no data, and why the risk plan is
//! not shown or its last query failed ([`risk_status`]): `服务器未提供风控` (`4004`),
//! `风控服务暂不可用 (6000 service_not_ready)`, `风控查询超时`, `风控回答无法读取`. A failure leaves
//! the last plan shown. The account's summary stays on the positions tab, the limits per currency
//! on the funds tab ([`super::funds`]).
//!
//! `服务器未提供目标功能` follows when the server serves no targets. Right below the last row of the
//! table (or below `暂无计划` when there is nothing to list) sits `＋目标`, which opens the target
//! dialog of a new target with a code field ([`super::target_dialog`]; the field starts with the new
//! order form's A-share symbol, if any). `＋目标` is on while logged in, while the server serves
//! targets and while no target dialog is open; hovering it disabled says why. The tab asks for
//! nothing itself (the schedule of [`crate::model::positions::RefreshSchedule`]).
//!
//! One row per position with a quantity, per symbol with an active target and per symbol of the risk
//! plan ([`crate::model::positions::with_risk_rows`], [`crate::model::positions::plan_rows`]), in the
//! order of [`crate::model::positions::rows`]: by absolute market value, largest first, then by
//! symbol; symbols without a position last, by symbol. The title counts the symbols with an active
//! target or a setting of the manager ([`crate::model::positions::plan_count`]). The actions are
//! those of the positions tab (`计`, `建`, `平`, [`super::positions::buttons`]); on a row without a
//! position `建` takes the side of its target. Every header is centred and every number
//! right-aligned. A plan is for its target day, so the headers do not say "today".
//!
//! With a risk plan the columns after the previous close come in two groups, each titled in the row
//! above the headers: `风控` on a tinted background and `目标`; their hovers say that risk control limits
//! today's orders and refuses those beyond, while targets refuse nothing. Without a plan to show
//! (none answered yet, or `4004`) only the target group is drawn, without titles. Each title stands
//! over the first column shown of its group; with every risk column hidden neither is drawn, nor
//! the tint.
//!
//! | Column | Shows | Hover |
//! |---|---|---|
//! | actions | `计`, `建`, `平`, small, text fixed | what they do, or why they are off |
//! | instrument (`商品`) | as on the positions tab, `贵州茅台 (600519)` with `融资`/`融券` after it for a margin class; a click fills the code into the new order form | market, currency, trade class |
//! | quantity | the position in signed lots, `0` for a flat one, empty without a position | shares, quantity at the open, sellable or to buy back, working orders of both sides |
//! | previous close (`昨收价`) | the price the plan is worked out at ([`crate::model::plan_price`]): the previous close of the row's day (its target's day, else today) | that day, where the price comes from, or what stands in for it (`尚无昨收，按 2026/11/25 15:00 K 线收盘价`, `尚无昨收，按标价`); the header says the target quantity is worked out at it |
//! | inventory range (`库存要求`) | the levels, `3 ~ 9`; `≥ 3` with a lower level only, `≤ 9` with an upper level only (an A-share position without a lower level), `不限` with neither (a level given as 0 sets none); `无` for `0 ~ 0` | each level: the quantity (`不限` without one), how it was set (`-50.00%` of the base, or a quantity and its share of the base), its source (`默认`, `经理人`) and time |
//! | current level (`当前水平`) | where the position now stands in the range, `(now − lower) ÷ (upper − lower)` in whole percent (`50%`); `无` when a side has no level or the upper level is not above the lower; the warning colour outside 0–100%. `now` is the position's quantity from the positions answer (a fill the risk control did not see, such as one before it started, does not move it), the risk plan's for a symbol without a position | the base at the day's baseline and when it was taken, the quantity now, the risk control's own count when it differs (`风控记录`), the working orders, the figures (`(2,300 – 1,000) ÷ (3,000 – 1,000) = 65%`) |
//! | target (`目标方向`) | side, `(明日)` or `(MM-DD)` when the target day is not today; centred | target day, when set, the target before, source, note |
//! | target amount (`目标金额`) | amount | currency |
//! | traded (`成交金额`) | the target day's amount signed by the target's side | bought and sold |
//! | target qty (`目标数量`) | lots at the previous close, rounded up | the price |
//! | traded qty (`成交数量`) | lots signed the same | bought and sold |
//! | done (`完成率`) | whole percent, the decimals cut off (`45%`); green from 95% ([`DONE_FROM_BP`]), red below 0 | working orders of the side, completion with them, gap after them, working orders of the other side |
//! | working (`挂单率`) | working shares of the target's side ÷ target shares, whole percent cut the same (`11%`), coloured the same; `—` without a target quantity | `2 手 ÷ 18 手` |
//! | covered (`目标率`) | (traded shares + working shares of the side) ÷ target shares, `55%`, coloured the same | `(8 + 2) 手 ÷ 18 手` |
//!
//! The risk figures are the server's, A-share quantities in lots with up to two decimals, FX
//! quantities in units of the base currency with thousands separators. A row of a market whose risk
//! control is off shows `无` in the risk columns (`该市场风控未启用` on hover), a symbol of a tracked
//! market the plan has no row of `无` as well (`该代码没有风控数据`), and a row of a margin class
//! leaves them empty. `无` is centred in its column, the figures right-aligned. A row without an active target leaves the eight target columns empty: the
//! traded figures are signed by the target's side, so there are none without one. Amounts are
//! rounded to cents with thousands separators ([`grouped`]).

use std::ops::Range;

use egui::{Button, Color32, Grid, Rect, RichText, ScrollArea, Shape, Ui};
use kunlun_client::{
    Describe, Lang, LevelBound, Market, QtyUnit, RiskPlan, RiskPlanSymbol, SettingSource, Side, TradeClass,
};

use super::columns::{settings_row, Group};
use super::export::{hint_note, of_cell, rgb, sheet, warn_note, ExportTab};
use super::positions::{
    actions_cell, failure_text, qty_cell, symbol_cell, symbol_text, working_text, Cell, Clicks, RowEnv, RowOrders,
};
use super::{code_label, error, header_row, hint, price_in};
use crate::app::{Conn, TradingApp};
use crate::i18n::Texts;
use crate::model::columns::{pick, Table, PLAN_COLUMNS, PLAN_RISK_COLUMNS, PLAN_TARGET_COLUMNS};
use crate::model::export::{Note, Section, Sheet, XCell};
use crate::model::money::{grouped, grouped_int};
use crate::model::plan_price::{row_plan_price, PlanPrice, PlanSource};
use crate::model::positions::{plan_rows, shanghai_day, with_risk_rows, PositionRow};
use crate::model::risk::{base_unit, is_current, qty_text, risk_cells as cells_of, RiskCells, RiskFailure, RiskState};
use crate::model::targets::{day_of, pct_text, signed_lots, TargetFigures, TargetView};
use crate::model::timefmt::{date_minute, date_time, now_us};
use crate::model::working::{opposite, same_and_opposite};
use crate::theme;

/// The risk columns among a row's cells after its actions and its symbol ([`cells`]).
const RISK_CELLS: Range<usize> = 2..4;

/// From what rate a target's completion, working rate and covered rate are green, in basis
/// points: 95%.
pub(crate) const DONE_FROM_BP: i64 = 9_500;

/// The column headers of the plan table, in order; the risk columns only with a risk plan to show.
pub(crate) fn columns(t: &Texts, risk: bool) -> Vec<&'static str> {
    let mut out = vec![t.col_actions, t.col_instrument, t.pos_col_qty, t.plan_col_prev_close];
    if risk {
        out.extend([t.risk_col_range, t.risk_col_level]);
    }
    out.extend([
        t.pos_col_target,
        t.pos_col_target_amount,
        t.pos_col_traded,
        t.pos_col_target_qty,
        t.pos_col_traded_qty,
        t.pos_col_done,
        t.pos_col_working_rate,
        t.pos_col_aim_rate,
    ]);
    out
}

/// The names of the plan table's columns ([`crate::model::columns::PLAN_COLUMNS`]), in the order of
/// [`columns`]; the risk columns only with a risk plan to show.
pub(crate) fn column_names(risk: bool) -> Vec<&'static str> {
    PLAN_COLUMNS
        .into_iter()
        .filter(|c| risk || !PLAN_RISK_COLUMNS.contains(c))
        .collect()
}

/// The hover tips of the plan table's headers, in column order; empty for none.
pub(crate) fn header_tips(t: &Texts, risk: bool) -> Vec<String> {
    let mut tips = vec![String::new(); columns(t, risk).len()];
    tips[3] = t.plan_prev_close_tip.to_string();
    if risk {
        for (i, tip) in [t.risk_range_tip, t.risk_level_tip].into_iter().enumerate() {
            tips[4 + i] = tip.to_string();
        }
    }
    let n = tips.len();
    tips[n - 2] = t.pos_working_rate_tip.to_string();
    tips[n - 1] = t.pos_aim_rate_tip.to_string();
    tips
}

/// Why `＋目标` is off: logged out (`active` false), no targets `served`, or a target dialog
/// already open.
pub(crate) fn add_target_block(t: &Texts, active: bool, served: bool, dialog_open: bool) -> Option<&'static str> {
    if !active {
        Some(t.status_logged_out)
    } else if !served {
        Some(t.pos_targets_off)
    } else if dialog_open {
        Some(t.pos_dialog_open)
    } else {
        None
    }
}

/// The risk plan as the rows show it in one frame.
pub(crate) struct RiskView<'a> {
    pub plan: &'a RiskPlan,
    /// The plan is not of today's risk day with its baseline: its figures are grey
    pub stale: bool,
}

/// Draws the plan tab.
pub fn show(app: &mut TradingApp, ui: &mut Ui) {
    let t = app.t();
    let headers = columns(t, true);
    let picked = settings_row(
        app,
        ui,
        &[Group {
            table: Table::Plan,
            title: None,
            headers: &headers,
        }],
    );
    let now = now_us();
    if let Some(pick) = picked {
        super::export::act(app, ui.ctx(), pick, ExportTab::Plan, |app| export_sheet(app, now));
    }
    let today = shanghai_day(now).unwrap_or_default();
    let active = matches!(app.conn, Conn::Active(_));
    let served = app.positions.targets_served();
    let plan = app.positions.risk.plan();
    let held = app.positions.rows(&app.live, now, app.last_disconnect_us);
    let all = with_risk_rows(
        held,
        plan,
        &app.positions.targets,
        &app.live,
        now,
        app.last_disconnect_us,
    );
    let table = plan_rows(&all, plan);
    if let Some(f) = app.positions.failure() {
        error(ui, failure_text(t, f));
    }
    if let Some((text, failed)) = risk_status(t, &app.positions.risk) {
        if failed {
            error(ui, text);
        } else {
            hint(ui, text);
        }
    }
    if !served {
        hint(ui, t.pos_targets_off);
    }
    // `＋目标` sits right below the last row of the table, or below the empty hint.
    let add_block = add_target_block(t, active, served, app.target_dialog.is_some());
    let add_button = |ui: &mut Ui| -> bool {
        let add = ui.add_enabled(add_block.is_none(), Button::new(t.pos_add_target));
        let clicked = add.clicked();
        add.on_hover_text(t.pos_add_target_hint)
            .on_disabled_hover_text(add_block.unwrap_or_default());
        clicked
    };
    if table.is_empty() {
        hint(ui, t.plan_empty);
        if add_button(ui) {
            app.open_new_target_dialog(now);
        }
        return;
    }
    let risk = plan.map(|plan| RiskView {
        plan,
        stale: !is_current(plan, today),
    });
    let names = column_names(risk.is_some());
    let shown = app.hidden_columns.mask(Table::Plan, &names);
    let visible = pick(&names, &shown);
    // The group titles only while a risk column is shown.
    let titled = risk.is_some() && visible.iter().any(|c| PLAN_RISK_COLUMNS.contains(c));
    let env = RowEnv::of(app, now);
    let mut clicks = Clicks::default();
    let mut add_target = false;
    ScrollArea::both()
        .id_salt("plan")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // The risk group's background goes under the table, once its area is known.
            let tint = ui.painter().add(Shape::Noop);
            let mut area: Option<Rect> = None;
            Grid::new("plan").striped(true).spacing([12.0, 4.0]).show(ui, |ui| {
                if titled {
                    area = group_row(ui, t, &visible);
                }
                header_row(
                    ui,
                    &pick(&columns(t, risk.is_some()), &shown),
                    &pick(&header_tips(t, risk.is_some()), &shown),
                );
                for row in &table {
                    let orders = env.orders(row);
                    if shown[0] {
                        actions_cell(ui, &env, row, &orders, &mut clicks);
                    }
                    if shown[1] {
                        symbol_cell(ui, &env, row, &mut clicks);
                    }
                    for (i, cell) in cells(&env, row, &orders, risk.as_ref()).into_iter().enumerate() {
                        if !shown[i + 2] {
                            continue;
                        }
                        let rect = cell.draw(ui);
                        if risk.is_some() && RISK_CELLS.contains(&i) {
                            area = Some(area.map_or(rect, |a| a.union(rect)));
                        }
                    }
                    ui.end_row();
                }
            });
            if let Some(a) = area {
                ui.painter()
                    .set(tint, Shape::rect_filled(a.expand(2.0), 2.0, theme::RISK_BG));
            }
            ui.add_space(4.0);
            add_target = add_button(ui);
        });
    clicks.apply(app, now);
    if add_target {
        app.open_new_target_dialog(now);
    }
}

/// What the tab exports at `now_us` ([`super::export`]): why the positions or the risk plan are not
/// shown and whether targets are served, then the table with the columns shown, without the actions,
/// its group titles over the first column shown of each group and its risk columns tinted, as the tab
/// draws them; `暂无计划` without a row.
pub(crate) fn export_sheet(app: &TradingApp, now_us: u64) -> Sheet {
    let t = app.t();
    let today = shanghai_day(now_us).unwrap_or_default();
    let plan = app.positions.risk.plan();
    let held = app.positions.rows(&app.live, now_us, app.last_disconnect_us);
    let all = with_risk_rows(
        held,
        plan,
        &app.positions.targets,
        &app.live,
        now_us,
        app.last_disconnect_us,
    );
    let table = plan_rows(&all, plan);
    let mut notes: Vec<Note> = app
        .positions
        .failure()
        .map(|f| warn_note(failure_text(t, f)))
        .into_iter()
        .collect();
    if let Some((text, failed)) = risk_status(t, &app.positions.risk) {
        notes.push(if failed { warn_note(text) } else { hint_note(text) });
    }
    if !app.positions.targets_served() {
        notes.push(hint_note(t.pos_targets_off));
    }
    if table.is_empty() {
        notes.push(hint_note(t.plan_empty));
        return sheet(app, t.tab_plan, notes, Vec::new());
    }
    let risk = plan.map(|plan| RiskView {
        plan,
        stale: !is_current(plan, today),
    });
    let names = column_names(risk.is_some());
    let shown = app.hidden_columns.mask(Table::Plan, &names);
    // Every column shown but the actions.
    let kept: Vec<usize> = (1..names.len()).filter(|i| shown[*i]).collect();
    let titled = risk.is_some() && kept.iter().any(|i| PLAN_RISK_COLUMNS.contains(&names[*i]));
    let headers = columns(t, risk.is_some());
    let first = |group: &[&str]| kept.iter().copied().find(|i| group.contains(&names[*i]));
    let (risk_at, target_at) = (first(&PLAN_RISK_COLUMNS), first(&PLAN_TARGET_COLUMNS));
    let groups = if titled {
        kept.iter()
            .map(|i| match Some(*i) {
                at if at == risk_at => XCell::text(t.risk_group).color(Some(rgb(theme::WARN))),
                at if at == target_at => XCell::text(t.target_group),
                _ => XCell::text(""),
            })
            .collect()
    } else {
        Vec::new()
    };
    let tinted = kept
        .iter()
        .map(|i| risk.is_some() && PLAN_RISK_COLUMNS.contains(&names[*i]))
        .collect();
    let env = RowEnv::of(app, now_us);
    let rows = table
        .iter()
        .map(|row| {
            let orders = env.orders(row);
            // Every column, the actions' one empty.
            let mut line = vec![
                XCell::text(String::new()),
                XCell::text(symbol_text(t, env.instruments, row)).mono(),
            ];
            line.extend(cells(&env, row, &orders, risk.as_ref()).iter().map(of_cell));
            kept.iter().map(|i| line[*i].clone()).collect()
        })
        .collect();
    let section = Section {
        groups,
        tinted,
        headers: kept.iter().map(|i| headers[*i].to_string()).collect(),
        rows,
    };
    sheet(app, t.tab_plan, notes, vec![section])
}

/// Draws the row of the group titles over the `visible` columns: `风控` over the first risk column
/// shown, `目标` over the first target column shown, each with what it means on hover; returns
/// where `风控` was drawn.
fn group_row(ui: &mut Ui, t: &Texts, visible: &[&str]) -> Option<Rect> {
    let first = |group: &[&str]| visible.iter().position(|c| group.contains(c));
    let (risk_at, target_at) = (first(&PLAN_RISK_COLUMNS), first(&PLAN_TARGET_COLUMNS));
    let mut at = None;
    for i in 0..visible.len() {
        if Some(i) == risk_at {
            let risk = ui.label(RichText::new(t.risk_group).strong().color(theme::WARN));
            at = Some(risk.rect);
            risk.on_hover_text(t.risk_group_tip);
        } else if Some(i) == target_at {
            ui.label(RichText::new(t.target_group).strong())
                .on_hover_text(t.target_group_tip);
        } else {
            ui.label("");
        }
    }
    ui.end_row();
    at
}

/// Why the tab shows no risk plan, or why the last plan query failed, and whether it is a failure:
/// `服务器未提供风控` for `4004` (no failure), `风控服务暂不可用 (6000 service_not_ready)` for another
/// status, `风控查询超时`, `风控回答无法读取`; `None` when the last query brought a plan.
pub(crate) fn risk_status(t: &Texts, risk: &RiskState) -> Option<(String, bool)> {
    if !risk.served() {
        return Some((t.risk_not_served.to_string(), false));
    }
    let text = match risk.failure()? {
        RiskFailure::Status(code) => format!("{} ({})", t.risk_unavailable, code_label(code)),
        RiskFailure::TimedOut => t.risk_timed_out.to_string(),
        RiskFailure::Unreadable => t.risk_unreadable.to_string(),
    };
    Some((text, true))
}

/// `默认` or `经理人`.
pub(crate) fn source_text(t: &Texts, source: SettingSource) -> &'static str {
    match source {
        SettingSource::Default => t.risk_source_default,
        SettingSource::Manager => t.risk_source_manager,
    }
}

/// The view of `row`'s target at the plan price `price` with its symbol's working orders, if it
/// has an active one.
pub(crate) fn view(
    env: &RowEnv,
    row: &PositionRow,
    orders: &RowOrders,
    price: Option<&PlanPrice>,
) -> Option<TargetView> {
    let target = row.target.as_ref()?;
    let (same, other) = same_and_opposite((orders.buy, orders.sell), target.side?);
    TargetView::of(target, price.map(|p| p.price), same, other, env.today)
}

/// The cells of a plan row after its actions and its symbol, in column order: the quantity and the
/// previous close, the risk columns with a risk plan to show (`risk`), the target columns, which are
/// empty without an active target.
fn cells(env: &RowEnv, row: &PositionRow, orders: &RowOrders, risk: Option<&RiskView>) -> Vec<Cell> {
    let price = row_plan_price(row, env.live, env.instruments, env.today);
    let mut out = vec![qty_cell(env, row, orders), prev_close_cell(env, row, price.as_ref())];
    if let Some(view) = risk {
        out.extend(risk_cells(env, view, row));
    }
    out.extend(target_cells(env, row, orders, price.as_ref()));
    out
}

/// The `昨收价` cell of a row: the plan price; on hover the day it is the previous close of and where
/// it comes from, or what stands in for it ([`plan_price_hover`]).
fn prev_close_cell(env: &RowEnv, row: &PositionRow, price: Option<&PlanPrice>) -> Cell {
    let hover = price.map_or_else(String::new, |p| plan_price_hover(env.t, env.tz, p));
    Cell::number(price_in(price.map(|p| p.price), row.market == Market::CnA)).hover(hover)
}

/// `2026-11-26 的昨收` and where it comes from (`来源 行情`, `来源 仓位服务`, `来源 商品档`), or what
/// stands in for it: `尚无昨收，按 2026/11/25 15:00 K 线收盘价`, `尚无昨收，按标价`.
pub(crate) fn plan_price_hover(t: &Texts, tz: &str, p: &PlanPrice) -> String {
    let day = day_of(p.day).map_or_else(|| p.day.to_string(), |d| d.format("%Y-%m-%d").to_string());
    let from = match p.source {
        PlanSource::Market => format!("{} {}", t.detail_source, t.plan_px_market),
        PlanSource::Server => format!("{} {}", t.detail_source, t.plan_px_server),
        PlanSource::Master => format!("{} {}", t.detail_source, t.plan_px_master),
        PlanSource::LastBar { bar_end_us } => t
            .plan_px_last_bar
            .replace("{time}", &date_minute(u64::try_from(bar_end_us).unwrap_or(0), tz)),
        PlanSource::Mark => t.plan_px_mark.to_string(),
    };
    format!("{}\n{from}", t.plan_px_day.replace("{day}", &day))
}

/// The risk columns of `row` (see the module documentation).
pub(crate) fn risk_cells(env: &RowEnv, view: &RiskView, row: &PositionRow) -> [Cell; 2] {
    let t = env.t;
    let dash = |hover: &str| {
        std::array::from_fn(|_| {
            Cell::number(t.risk_none.to_string())
                .hover(hover.to_string())
                .centered()
        })
    };
    match cells_of(view.plan, row.market, &row.symbol, row.trade_class == TradeClass::Cash) {
        RiskCells::Blank => std::array::from_fn(|_| Cell::number(String::new())),
        RiskCells::MarketOff => dash(t.risk_market_off),
        RiskCells::NoData => dash(t.risk_no_data),
        RiskCells::Symbol(s) => symbol_cells(env, view, s, row.position.as_ref().map(|p| p.qty)),
    }
}

/// The risk columns of a symbol's row of the plan: inventory range and current level.
/// `held` is the position's quantity from the positions answer, the quantity the current level is
/// measured with; without one, the risk plan's.
fn symbol_cells(env: &RowEnv, view: &RiskView, s: &RiskPlanSymbol, held: Option<i64>) -> [Cell; 2] {
    let t = env.t;
    let unit = unit_word(t, s);
    let raw = |q: i64| with_unit(q, &unit);
    let color = |zero: bool| {
        if view.stale {
            Some(theme::HINT)
        } else if zero {
            Some(theme::WARN)
        } else {
            None
        }
    };
    let stale = |hover: String| {
        if view.stale {
            format!("{}\n{hover}", t.risk_waiting_sync)
        } else {
            hover
        }
    };
    let synced = u64::try_from(view.plan.header.synced_us).unwrap_or(0);
    let mut base = vec![format!("{} {}", t.risk_col_base, raw(s.base_qty))];
    if synced > 0 {
        base.push(format!("{} {}", t.risk_synced, date_time(synced, env.tz)));
    }
    let now = held.unwrap_or(s.qty_now);
    base.push(format!("{} {}", t.risk_now, raw(now)));
    if now != s.qty_now {
        base.push(format!("{} {}", t.risk_engine_now, raw(s.qty_now)));
    }
    base.push(format!(
        "{} {} / {} {}",
        t.risk_working_buy,
        raw(s.working_buy),
        t.risk_working_sell,
        raw(s.working_sell)
    ));
    // Both sides need a level for a range to measure the position in.
    let both = s.lower_bounded() && s.upper_bounded();
    let level = level_pct(now, s.lower, s.upper).filter(|_| both);
    let level_text = level.map_or_else(|| t.risk_none.to_string(), |p| format!("{p}%"));
    if both {
        base.push(format!(
            "({} – {}) ÷ ({} – {}) = {level_text}",
            signed_int(now),
            signed_int(s.lower),
            grouped_int(s.upper),
            signed_int(s.lower)
        ));
    }
    let outside = level.is_some_and(|p| !(0..=100).contains(&p));
    let range_hover = format!(
        "{}\n{}",
        level_hover(t, env.tz, t.risk_col_lower, s, s.lower, s.lower_input, &unit),
        level_hover(t, env.tz, t.risk_col_upper, s, s.upper, s.upper_input, &unit)
    );
    let (range, word) = range_text(t, s);
    // `无` and `不限` are centred, figures right-aligned.
    let center = |c: Cell, none: bool| if none { c.centered() } else { c };
    [
        center(Cell::number(range).color(color(false)).hover(stale(range_hover)), word),
        center(
            Cell::number(level_text)
                .color(color(outside))
                .hover(stale(base.join("\n"))),
            level.is_none(),
        ),
    ]
}

/// The inventory range of `s`: `3 ~ 9`; `≥ 3` or `≤ 9` with a level on one side only; `不限` with
/// none; `无` for `0 ~ 0`. The second value says whether the text is a word (centred) rather than
/// figures.
pub(crate) fn range_text(t: &Texts, s: &RiskPlanSymbol) -> (String, bool) {
    let q = |v: i64| qty_text(s.qty_unit, v);
    match (s.lower_bounded(), s.upper_bounded()) {
        (true, true) if s.lower == 0 && s.upper == 0 => (t.risk_none.to_string(), true),
        (true, true) => (format!("{} ~ {}", q(s.lower), q(s.upper)), false),
        (true, false) => (format!("≥ {}", q(s.lower)), false),
        (false, true) => (format!("≤ {}", q(s.upper)), false),
        (false, false) => (t.risk_no_limit.to_string(), true),
    }
}

/// The unit of a symbol's quantities in a hover: `股` (`shares`) for shares, the base currency of an
/// FX pair (`EUR`), or nothing.
fn unit_word(t: &Texts, s: &RiskPlanSymbol) -> String {
    match s.qty_unit {
        QtyUnit::Shares => t.risk_shares.to_string(),
        QtyUnit::BaseUnits => base_unit(s.market, &s.symbol).map_or_else(String::new, |c| c.to_string()),
    }
}

/// `2,300 股`, `300,000 EUR`, or the number alone without a unit.
fn with_unit(q: i64, unit: &str) -> String {
    if unit.is_empty() {
        grouped_int(q)
    } else {
        format!("{} {unit}", grouped_int(q))
    }
}

/// Where `now` stands between `lower` and `upper`, `(now − lower) ÷ (upper − lower)` in whole
/// percent rounded half away from zero (below 0 under the lower level, above 100 over the upper);
/// `None` when `upper` is not above `lower`.
fn level_pct(now: i64, lower: i64, upper: i64) -> Option<i64> {
    let span = i128::from(upper) - i128::from(lower);
    if span <= 0 {
        return None;
    }
    let n = (i128::from(now) - i128::from(lower)) * 100;
    let (q, r) = (n / span, n % span);
    let away = r.abs() * 2 >= span;
    i64::try_from(if away { q + n.signum() } else { q }).ok()
}

/// An integer with thousands separators, in parentheses when negative.
fn signed_int(v: i64) -> String {
    if v < 0 {
        format!("({})", grouped_int(v))
    } else {
        grouped_int(v)
    }
}

/// A level's hover: the quantity, how it was set (a share of the base, or a quantity with its share
/// of a base that is not zero), its source and when it was set; `不限` for a level given as 0.
fn level_hover(
    t: &Texts,
    tz: &str,
    label: &str,
    s: &RiskPlanSymbol,
    level: i64,
    input: LevelBound,
    unit: &str,
) -> String {
    if input.is_unbounded() {
        let mut lines = vec![
            format!("{label} {}", t.risk_no_limit),
            format!("{} {}", t.risk_source, source_text(t, s.source)),
        ];
        if s.set_us > 0 {
            lines.push(format!("{} {}", t.pos_set_at, date_time(s.set_us.unsigned_abs(), tz)));
        }
        return lines.join("\n");
    }
    let set = match input {
        LevelBound::Pct { bp } => signed_pct(i64::from(bp)),
        LevelBound::Qty { qty } => match vs_base_bp(qty, s.base_qty) {
            Some(bp) => format!("{}（{} {}）", with_unit(qty, unit), t.risk_vs_base, signed_pct(bp)),
            None => with_unit(qty, unit),
        },
    };
    let mut lines = vec![
        format!("{label} {}", with_unit(level, unit)),
        format!("{} {set}", t.risk_set_as),
        format!("{} {}", t.risk_source, source_text(t, s.source)),
    ];
    if s.set_us > 0 {
        lines.push(format!("{} {}", t.pos_set_at, date_time(s.set_us.unsigned_abs(), tz)));
    }
    lines.join("\n")
}

/// `+50.00%`, `-50.00%`, `0.00%`.
fn signed_pct(bp: i64) -> String {
    if bp > 0 {
        format!("+{}", pct_text(bp))
    } else {
        pct_text(bp)
    }
}

/// `(level − base) ÷ |base|` in basis points, rounded half away from zero; `None` for a base of zero.
fn vs_base_bp(level: i64, base: i64) -> Option<i64> {
    if base == 0 {
        return None;
    }
    let (n, d) = ((i128::from(level) - i128::from(base)) * 10_000, i128::from(base).abs());
    let (q, r) = (n / d, n % d);
    let rounded = if r.abs() * 2 >= d { q + n.signum() } else { q };
    i64::try_from(rounded).ok()
}

/// The target columns of a row at the plan price `price`: empty without an active target.
fn target_cells(env: &RowEnv, row: &PositionRow, orders: &RowOrders, price: Option<&PlanPrice>) -> Vec<Cell> {
    let (t, lang) = (env.t, env.lang);
    let none = || t.none.to_string();
    let Some(v) = view(env, row, orders, price) else {
        let mut out = vec![Cell::label(String::new())];
        out.extend((0..7).map(|_| Cell::number(String::new())));
        return out;
    };
    let fig = &v.figures;
    let cna = row.market == Market::CnA;
    let traded_hover = traded_hover(t, lang, &v);
    vec![
        Cell::label(target_text(t, lang, &v))
            .color(Some(theme::side(Some(fig.side))))
            .hover(target_hover(t, lang, &v, env.tz))
            .centered(),
        Cell::number(grouped(fig.amount)).hover(v.ccy.to_string()),
        Cell::number(grouped(fig.traded)).hover(traded_hover.clone()),
        Cell::number(fig.lots.map_or_else(none, |l| l.to_string())).hover(format!(
            "{} {}",
            t.pos_priced_at,
            price_in(fig.price, cna)
        )),
        Cell::number(signed_lots(fig.traded_shares)).hover(traded_hover),
        Cell::number(fig.done_text())
            .color(done_color(fig.done_bp))
            .hover(done_hover(t, lang, &v)),
        Cell::number(fig.working_text())
            .color(done_color(fig.working_bp))
            .hover(rate_hover(t, fig, false)),
        Cell::number(fig.aim_text())
            .color(done_color(fig.aim_bp))
            .hover(rate_hover(t, fig, true)),
    ]
}

/// The figures of the working rate, `2 手 ÷ 18 手`, or of the covered rate (`aim`),
/// `(8 + 2) 手 ÷ 18 手`; empty without a target quantity.
fn rate_hover(t: &Texts, fig: &TargetFigures, aim: bool) -> String {
    let Some(target) = fig
        .target_shares()
        .and_then(|s| i64::try_from(s).ok())
        .filter(|&s| s > 0)
    else {
        return String::new();
    };
    let working = signed_lots(i64::try_from(fig.same.shares).unwrap_or(i64::MAX));
    let lots = t.pos_lots;
    if aim {
        format!(
            "({} + {working}) {lots} ÷ {} {lots}",
            signed_lots(fig.traded_shares),
            signed_lots(target)
        )
    } else {
        format!("{working} {lots} ÷ {} {lots}", signed_lots(target))
    }
}

/// `买入`, with `(明日)` or `(11-09)` after it when the target day is not today.
pub(crate) fn target_text(t: &Texts, lang: Lang, v: &TargetView) -> String {
    let side = v.figures.side.describe(lang);
    match v.marker {
        Some(m) => format!("{side} {}", m.label(t.pos_tomorrow)),
        None => side.to_string(),
    }
}

/// The target day, when the target was set, the target before that change, its source and note.
pub(crate) fn target_hover(t: &Texts, lang: Lang, v: &TargetView, tz: &str) -> String {
    let day = day_of(v.target_day).map_or_else(|| v.target_day.to_string(), |d| d.format("%Y-%m-%d").to_string());
    let set_at = date_time(u64::try_from(v.set_us).unwrap_or(0), tz);
    let before = v.prev_side.map_or_else(
        || t.none.to_string(),
        |s| format!("{} {}", s.describe(lang), grouped(v.prev_amount)),
    );
    let mut lines = vec![
        format!("{} {day}", t.pos_target_day),
        format!("{} {set_at}", t.pos_set_at),
        format!("{} {before}", t.pos_prev_target),
        format!("{} {}", t.detail_source, v.source.as_str()),
    ];
    if !v.note.is_empty() {
        lines.push(format!("{} {}", t.pos_note, v.note));
    }
    lines.join("\n")
}

/// What was bought and sold on the target day: `买入 10 手 1,705,000.00`, `卖出 2 手 342,400.00`.
fn traded_hover(t: &Texts, lang: Lang, v: &TargetView) -> String {
    let legs = &v.figures.legs;
    [
        (Side::Buy, legs.buy_qty, legs.buy_amt),
        (Side::Sell, legs.sell_qty, legs.sell_amt),
    ]
    .map(|(side, qty, amt)| {
        format!(
            "{} {} {} {}",
            side.describe(lang),
            signed_lots(qty),
            t.pos_lots,
            grouped(amt)
        )
    })
    .join("\n")
}

/// Green from [`DONE_FROM_BP`] (95%), red below zero.
fn done_color(bp: Option<i64>) -> Option<Color32> {
    match bp {
        Some(bp) if bp >= DONE_FROM_BP => Some(theme::OK),
        Some(bp) if bp < 0 => Some(theme::WARN),
        _ => None,
    }
}

/// The working orders of the target's side, the completion counting them, the gap after them in
/// amount and lots, and the working orders of the other side:
///
/// ```text
/// 在途 买入 2 手 342,000.00
/// 含在途 56.82%
/// 差额（扣在途） 1,295,400.00 / 8 手
/// 反向在途 卖出 —
/// ```
pub(crate) fn done_hover(t: &Texts, lang: Lang, v: &TargetView) -> String {
    let fig = &v.figures;
    let incl = fig.incl_working_bp.map_or_else(|| t.none.to_string(), pct_text);
    let qty_gap = fig
        .qty_gap
        .map_or_else(|| t.none.to_string(), |s| format!("{} {}", signed_lots(s), t.pos_lots));
    let mut lines = vec![
        format!("{} {}", t.pos_working, working_text(t, lang, fig.side, &fig.same)),
        format!("{} {incl}", t.pos_incl_working),
        format!("{} {} / {qty_gap}", t.pos_gap, grouped(fig.gap)),
        format!(
            "{} {}",
            t.pos_opposite,
            working_text(t, lang, opposite(fig.side), &fig.opposite)
        ),
    ];
    if fig.same.estimated || fig.opposite.estimated {
        lines.push(t.pos_working_estimated.to_string());
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use kunlun_client::{Amount, Ccy, RiskMode, TargetSnapshot, TargetSource, TradeClass};

    use super::*;
    use crate::i18n::{EN, ZH_CN};
    use crate::model::instruments::tests::NO_INSTRUMENTS;
    use crate::model::positions::{LiveFigures, LivePrices, PositionsState, PriceSource};
    use crate::model::risk::tests::{market_item, plan as risk_plan, DAY as RISK_DAY};
    use crate::model::working::Working;
    use crate::ui::positions::tests::{amt, env, px, row, sell, snapshot, working, DAY, NOW, TZ};

    /// A buy target of 3,000,000.00 with 1,000 bought for 1,705,000.00 and 200 sold for
    /// 342,400.00 on `day`.
    fn target(day: u32) -> TargetSnapshot {
        TargetSnapshot {
            market: Market::CnA,
            symbol: "600519".into(),
            ccy: Ccy::CNY,
            trading_day: day,
            side: Some(Side::Buy),
            amount: amt("3000000"),
            rev: 2,
            set_us: (NOW - 3_600_000_000) as i64,
            set_session_id: 7,
            source: TargetSource::Client,
            prev_side: Some(Side::Buy),
            prev_amount: amt("1000000"),
            legs_day: day,
            day_buy_qty: 1_000,
            day_buy_amt: amt("1705000"),
            day_sell_qty: 200,
            day_sell_amt: amt("342400"),
            note: "分三天建仓".into(),
        }
    }

    /// 600519 at 1,710.00 from a bar of 10:30.
    fn at_1710() -> LiveFigures {
        LiveFigures {
            price: Some(px("1710.00")),
            source: PriceSource::Live,
            time_us: (NOW - 300_000_000) as i64,
            ..LiveFigures::default()
        }
    }

    #[test]
    fn target_cells_follow_the_worked_examples() {
        // Example 2b: 2 lots working at 1,710.00 on the target's side.
        let v = TargetView::of(
            &target(DAY),
            Some(px("1710.00")),
            working(200, "342000"),
            Working::default(),
            DAY,
        )
        .unwrap();
        assert_eq!((v.figures.lots, v.figures.done_text()), (Some(18), "45%".to_string()));
        assert_eq!(
            (v.figures.working_text(), v.figures.aim_text()),
            ("11%".to_string(), "55%".to_string())
        );
        assert_eq!(
            (
                rate_hover(&ZH_CN, &v.figures, false),
                rate_hover(&ZH_CN, &v.figures, true)
            ),
            ("2 手 ÷ 18 手".to_string(), "(8 + 2) 手 ÷ 18 手".to_string())
        );
        assert_eq!(target_text(&ZH_CN, Lang::ZhCn, &v), "买入");
        assert_eq!(
            done_hover(&ZH_CN, Lang::ZhCn, &v),
            "在途 买入 2 手 342,000.00\n含在途 56.82%\n差额（扣在途） 1,295,400.00 / 8 手\n反向在途 卖出 —"
        );
        assert_eq!(
            done_hover(&EN, Lang::En, &v),
            "Working Buy 2 lots 342,000.00\nWith working orders 56.82%\nGap after working orders 1,295,400.00 / 8 lots\nWorking, other side Sell —"
        );
        assert_eq!(
            traded_hover(&ZH_CN, Lang::ZhCn, &v),
            "买入 10 手 1,705,000.00\n卖出 2 手 342,400.00"
        );
        assert_eq!(target_hover(&ZH_CN, Lang::ZhCn, &v, TZ), "目标日 2026-11-09\n设置时间 2026-11-09 09:35:00.000\n上次调整 买入 1,000,000.00\n来源 client\n备注 分三天建仓");
        assert_eq!(
            (
                done_color(v.figures.done_bp),
                done_color(Some(10_000)),
                done_color(Some(-1))
            ),
            (None, Some(theme::OK), Some(theme::WARN))
        );
        // Green from 95%.
        assert_eq!(
            (
                done_color(Some(9_499)),
                done_color(Some(DONE_FROM_BP)),
                done_color(Some(0))
            ),
            (None, Some(theme::OK), None)
        );
        // A target for the next day, and one after a weekend.
        let tomorrow = TargetView::of(
            &target(DAY + 1),
            Some(px("1710.00")),
            Working::default(),
            Working::default(),
            DAY,
        )
        .unwrap();
        assert_eq!(
            (
                target_text(&ZH_CN, Lang::ZhCn, &tomorrow),
                target_text(&EN, Lang::En, &tomorrow)
            ),
            ("买入 (明日)".to_string(), "Buy (tomorrow)".to_string())
        );
        let monday = TargetView::of(
            &target(20_261_116),
            Some(px("1710.00")),
            Working::default(),
            Working::default(),
            20_261_113,
        )
        .unwrap();
        assert_eq!(target_text(&ZH_CN, Lang::ZhCn, &monday), "买入 (11-16)");
    }

    #[test]
    fn a_plan_row_shows_the_position_the_price_and_the_target() {
        let state = PositionsState::default();
        let e = env(&ZH_CN, Lang::ZhCn, &state);
        // Held: 28 lots, the target of example 2b.
        let mut held = row(TradeClass::Cash, at_1710(), Some(snapshot()));
        held.target = Some(target(DAY));
        let orders = RowOrders {
            buy: working(200, "342000"),
            sell: Working::default(),
            open: Some(Side::Buy),
            close: sell(2_000),
        };
        let c = cells(&e, &held, &orders, None);
        let texts: Vec<&str> = c.iter().map(|c| c.text.as_str()).collect();
        // At the position's previous close of 1,700.00, not the mark of 1,710.00.
        assert_eq!(
            texts,
            [
                "28",
                "1700.00",
                "买入",
                "3,000,000.00",
                "1,362,600.00",
                "18",
                "8",
                "45%",
                "11%",
                "55%"
            ]
        );
        assert_eq!(
            c.len() + 2,
            columns(&ZH_CN, false).len(),
            "after the actions and the symbol"
        );
        // Numbers right-aligned, the side not.
        let numbers: Vec<bool> = c.iter().map(|c| c.number).collect();
        assert_eq!(numbers, [true, true, false, true, true, true, true, true, true, true]);
        assert_eq!(c[1].hover, "2026-11-09 的昨收\n来源 仓位服务");
        assert_eq!(
            c.iter().map(|c| c.centered).collect::<Vec<_>>(),
            [false, false, true, false, false, false, false, false, false, false],
            "the side centred"
        );
        assert_eq!(
            (c[2].color, c[3].hover.as_str(), c[5].hover.as_str()),
            (Some(theme::side(Some(Side::Buy))), "CNY", "计算价格 1700.00")
        );
        assert!(
            c[7].hover.starts_with("在途 买入 2 手 342,000.00\n含在途 56.82%"),
            "{}",
            c[7].hover
        );
        assert_eq!(
            (c[8].hover.as_str(), c[9].hover.as_str()),
            ("2 手 ÷ 18 手", "(8 + 2) 手 ÷ 18 手")
        );
        // Never held, set for tomorrow: the quantity is empty, nothing traded yet.
        let mut fresh = target(DAY + 1);
        (
            fresh.day_buy_qty,
            fresh.day_buy_amt,
            fresh.day_sell_qty,
            fresh.day_sell_amt,
        ) = (0, Amount::ZERO, 0, Amount::ZERO);
        let mut never = row(TradeClass::Cash, at_1710(), None);
        never.target = Some(fresh);
        let c = cells(&e, &never, &RowOrders::default(), None);
        let texts: Vec<&str> = c.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "",
                "1710.00",
                "买入 (明日)",
                "3,000,000.00",
                "0.00",
                "18",
                "0",
                "0%",
                "0%",
                "0%"
            ]
        );
        assert_eq!(c[0].hover, "");
        assert_eq!(
            c[1].hover, "2026-11-10 的昨收\n尚无昨收，按标价",
            "no previous close known: the mark stands in"
        );
        // Held without a target, or with one cleared meanwhile: the position and the price, the eight
        // target columns empty and without a hover.
        let mut untargeted = row(TradeClass::Cash, at_1710(), Some(snapshot()));
        for kept in [
            None,
            Some(TargetSnapshot {
                side: None,
                ..target(DAY)
            }),
        ] {
            untargeted.target = kept;
            let c = cells(&e, &untargeted, &RowOrders::default(), None);
            let texts: Vec<&str> = c.iter().map(|c| c.text.as_str()).collect();
            assert_eq!(texts, ["28", "1700.00", "", "", "", "", "", "", "", ""]);
            assert_eq!(c.len() + 2, columns(&ZH_CN, false).len());
            assert!(c[2..].iter().all(|c| c.hover.is_empty() && c.color.is_none()), "{c:?}");
        }
    }

    /// A bar of 600519 of `day` closing at `close` at 10:30, with the previous close `prev`.
    fn market_bar(day: u32, close: &str, prev: &str) -> kunlun_client::MarketData {
        kunlun_client::MarketData {
            market: Market::CnA,
            symbol: "600519".into(),
            trading_day: day,
            period_s: 300,
            bar_end_us: (NOW - 300_000_000) as i64,
            open: px(close),
            high: px(close),
            low: px(close),
            close: px(close),
            volume: 0,
            is_final: false,
            prev_close: Some(px(prev)),
            fresh_until_us: 0,
            state: 1,
        }
    }

    #[test]
    fn the_target_quantity_is_worked_out_at_the_previous_close() {
        let state = PositionsState::default();
        let mut live = LivePrices::default();
        live.on_data(&market_bar(DAY, "1750.00", "1600.00"), NOW);
        let e = RowEnv {
            live: &live,
            ..env(&ZH_CN, Lang::ZhCn, &state)
        };
        // A target of today: the market data's previous close of 1,600.00, while the mark is
        // 1,710.00 and the position's previous close 1,700.00: 3,000,000 ÷ 160,000 = 18.75, 19 lots.
        let mut held = row(TradeClass::Cash, at_1710(), Some(snapshot()));
        held.target = Some(target(DAY));
        let c = cells(&e, &held, &RowOrders::default(), None);
        assert_eq!(
            (c[1].text.as_str(), c[1].hover.as_str()),
            ("1600.00", "2026-11-09 的昨收\n来源 行情")
        );
        assert_eq!((c[5].text.as_str(), c[5].hover.as_str()), ("19", "计算价格 1600.00"));
        // A target of the next day: today is before its day, so today's latest price stands in:
        // 3,000,000 ÷ 175,000 = 17.14, 18 lots.
        held.target = Some(target(DAY + 1));
        let c = cells(&e, &held, &RowOrders::default(), None);
        assert_eq!((c[1].text.as_str(), c[5].text.as_str()), ("1750.00", "18"));
        assert_eq!(
            c[1].hover,
            "2026-11-10 的昨收\n尚无昨收，按 2026/11/09 10:30 K 线收盘价"
        );
        let p = row_plan_price(&held, &live, &NO_INSTRUMENTS, DAY).unwrap();
        assert_eq!(
            plan_price_hover(&EN, TZ, &p),
            "Previous close for 2026-11-10\nNo previous close yet: the close of the bar of 2026/11/09 10:30"
        );
        // Without a target: today's previous close.
        held.target = None;
        assert_eq!(cells(&e, &held, &RowOrders::default(), None)[1].text, "1600.00");
        // Without any price: empty, and no target quantity.
        let mut bare = row(TradeClass::Cash, LiveFigures::default(), None);
        (bare.symbol, bare.target) = ("000001".into(), Some(target(DAY)));
        let c = cells(&e, &bare, &RowOrders::default(), None);
        assert_eq!(
            (c[1].text.as_str(), c[1].hover.as_str(), c[5].text.as_str()),
            ("—", "", "—")
        );
    }

    #[test]
    fn add_target_is_on_while_targets_can_be_set() {
        let z = &ZH_CN;
        assert_eq!(add_target_block(z, true, true, false), None);
        assert_eq!(add_target_block(z, false, true, false), Some("未登录"));
        assert_eq!(add_target_block(z, true, false, false), Some("服务器未提供目标功能"));
        assert_eq!(add_target_block(z, true, true, true), Some("目标窗口已打开"));
        assert_eq!(
            (z.pos_add_target_hint, EN.pos_add_target_hint),
            ("输入 A 股代码设置目标", "Set a target for any A-share symbol")
        );
        assert_eq!((z.pos_add_target, EN.pos_add_target), ("＋目标", "+ Target"));
        // The previous close's header says what it is, the two rates how they are made, the other
        // headers say nothing.
        let tips = header_tips(z, false);
        assert_eq!(tips[3], "目标日前一交易日的收盘价，盘中不变；目标数量按此价格计算");
        assert_eq!((columns(z, false)[3], columns(&EN, false)[3]), ("昨收价", "Prev close"));
        assert_eq!(
            tips[10..],
            [
                "目标方向的挂单数量 ÷ 目标数量",
                "(成交数量 + 目标方向的挂单数量) ÷ 目标数量"
            ]
        );
        assert!(
            tips[..10].iter().enumerate().all(|(i, t)| i == 3 || t.is_empty()),
            "{tips:?}"
        );
    }

    /// The risk state after an answer of `status` with `plan`.
    fn risk_state(status: u16, plan: Option<RiskPlan>) -> RiskState {
        let mut s = RiskState::default();
        s.on_answer(kunlun_client::QueryResult {
            request_id: 1,
            kind: kunlun_client::QueryKind::RiskPlan,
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
            risk_plan: plan,
            tasks: None,
            parts: 1,
        });
        s
    }

    fn texts(cells: &[Cell]) -> Vec<&str> {
        cells.iter().map(|c| c.text.as_str()).collect()
    }

    #[test]
    fn the_risk_group_sits_between_the_mark_and_the_target() {
        let z = &ZH_CN;
        assert_eq!(
            columns(z, true),
            [
                "操作",
                "商品",
                "数量",
                "昨收价",
                "库存要求",
                "当前水平",
                "目标方向",
                "目标金额",
                "成交金额",
                "目标数量",
                "成交数量",
                "完成率",
                "挂单率",
                "目标率",
            ]
        );
        assert_eq!(columns(&EN, true)[4..6], ["Inventory range", "Current level"]);
        let tips = header_tips(z, true);
        assert_eq!(
            tips[4..6],
            [
                "持仓须维持在下限 ~ 上限之间：卖出不得低于下限，买入不得高于上限",
                "(目前数量 – 下限) ÷ (上限 – 下限)",
            ]
        );
        assert!(tips[6..12].iter().all(String::is_empty) && tips[3] == z.plan_prev_close_tip);
        assert_eq!(tips[12..], [z.pos_working_rate_tip, z.pos_aim_rate_tip]);
        // The groups say what binds and what does not.
        assert_eq!((z.risk_group, z.target_group), ("风控", "目标"));
        assert_eq!(
            (z.risk_group_tip, z.target_group_tip),
            (
                "风控：经理人设置的当日限制，超过会被拒单",
                "目标：不强制的计划，不会拒单"
            )
        );
        assert_eq!(RISK_CELLS.len(), 2);
    }

    #[test]
    fn risk_columns_show_the_servers_figures() {
        let state = PositionsState::default();
        let e = env(&ZH_CN, Lang::ZhCn, &state);
        let plan = risk_plan(RISK_DAY, true);
        let view = RiskView {
            plan: &plan,
            stale: false,
        };
        // 600519: 2,000 at the baseline, 2,300 now, 300 buying; levels 1,000 and 3,000 by default.
        let mut held = row(TradeClass::Cash, at_1710(), Some(snapshot()));
        held.target = Some(target(DAY));
        let orders = RowOrders {
            buy: working(200, "342000"),
            sell: Working::default(),
            open: Some(Side::Buy),
            close: sell(2_000),
        };
        let c = cells(&e, &held, &orders, Some(&view));
        // The position's 2,800 (the plan counts 2,300) between 1,000 and 3,000: (2,800 − 1,000) ÷ 2,000.
        assert_eq!(
            texts(&c),
            [
                "28",
                "1700.00",
                "10 ~ 30",
                "90%",
                "买入",
                "3,000,000.00",
                "1,362,600.00",
                "18",
                "8",
                "45%",
                "11%",
                "55%"
            ]
        );
        assert_eq!(c.len() + 2, columns(&ZH_CN, true).len());
        let risk = &c[RISK_CELLS];
        assert!(risk.iter().all(|c| c.number && c.color.is_none()), "{risk:?}");
        let hovers: Vec<&str> = risk.iter().map(|c| c.hover.as_str()).collect();
        assert_eq!(hovers, [
            "下限 1,000 股\n设置 -50.00%\n来源 默认\n上限 3,000 股\n设置 +50.00%\n来源 默认",
            "基准 2,000 股\n换日 2026-11-10 08:00:03.000\n目前 2,800 股\n风控记录 2,300 股\n在途买入 300 股 / 在途卖出 0 股\n(2,800 – 1,000) ÷ (3,000 – 1,000) = 90%",
        ]);
        // 000002, only in the plan: the manager's upper level of 5,000; nothing to sell (warning).
        let mut only = row(TradeClass::Cash, at_1710(), None);
        only.symbol = "000002".into();
        let c = risk_cells(&e, &view, &only);
        assert_eq!(texts(&c), ["0 ~ 50", "0%"]);
        assert!(c.iter().all(|c| !c.centered), "figures stay right-aligned");
        assert_eq!(c.clone().map(|c| c.color), [None, None]);
        assert!(
            c[0].hover
                .ends_with("\n上限 5,000 股\n设置 5,000 股\n来源 经理人\n设置时间 2026-11-10 11:32:00.000"),
            "{}",
            c[0].hover
        );
        assert!(c[1].hover.ends_with("\n(0 – 0) ÷ (5,000 – 0) = 0%"), "{}", c[1].hover);
        // EURUSD in base units: nothing more may be bought (warning), no market rule for selling.
        let fx = PositionRow {
            market: Market::Fx,
            symbol: "EURUSD".into(),
            ccy: Ccy::USD,
            ..row(TradeClass::Cash, LiveFigures::default(), None)
        };
        let c = risk_cells(&e, &view, &fx);
        assert_eq!(texts(&c), ["100,000 ~ 300,000", "100%"]);
        assert_eq!(
            c.clone().map(|c| c.color),
            [None, None],
            "at the upper level, not beyond"
        );
        assert!(
            c[0].hover
                .starts_with("下限 100,000 EUR\n设置 -50.00%\n来源 默认\n上限 300,000 EUR"),
            "{}",
            c[0].hover
        );
        assert!(
            c[1].hover
                .ends_with("\n(300,000 – 100,000) ÷ (300,000 – 100,000) = 100%"),
            "{}",
            c[1].hover
        );
        // Levels of 0 ~ 0: `无` in both columns.
        let mut flat = plan.clone();
        for s in flat.symbols.iter_mut().filter(|s| s.symbol == "000002") {
            (s.lower, s.upper) = (0, 0);
        }
        let c = risk_cells(
            &e,
            &RiskView {
                plan: &flat,
                stale: false,
            },
            &only,
        );
        assert_eq!(
            (texts(&c), c.clone().map(|c| c.centered)),
            (vec!["无", "无"], [true, true]),
            "`无` centred"
        );
        // A margin row: nothing. A symbol of a tracked market the plan has no row of, and a market
        // that is off: `无` and why.
        let margin = risk_cells(
            &e,
            &view,
            &row(TradeClass::MarginBuy, LiveFigures::default(), Some(snapshot())),
        );
        assert!(margin.iter().all(|c| c.text.is_empty() && c.hover.is_empty()));
        let mut unknown = row(TradeClass::Cash, LiveFigures::default(), None);
        unknown.symbol = "300750".into();
        let c = risk_cells(&e, &view, &unknown);
        assert!(
            c.iter()
                .all(|c| c.text == "无" && c.centered && c.hover == "该代码没有风控数据"),
            "{c:?}"
        );
        let mut cna_only = plan.clone();
        cna_only.markets = vec![
            market_item(Market::Fx, RiskMode::Off),
            market_item(Market::CnA, RiskMode::Enforce),
        ];
        cna_only.symbols.retain(|s| s.market == Market::CnA);
        cna_only.pools.retain(|p| p.ccy == Ccy::CNY);
        let c = risk_cells(
            &e,
            &RiskView {
                plan: &cna_only,
                stale: false,
            },
            &fx,
        );
        assert!(
            c.iter().all(|c| c.text == "无" && c.hover == "该市场风控未启用"),
            "{c:?}"
        );
        assert_eq!(
            risk_cells(
                &env(&EN, Lang::En, &state),
                &RiskView {
                    plan: &cna_only,
                    stale: false
                },
                &fx
            )[0]
            .hover,
            "Risk control is off for this market"
        );
        // The position's quantity counts, not the risk control's: 600519 sold out though the plan
        // still counts 2,300 (a sale before risk control started): (0 − 1,000) ÷ 2,000.
        let mut sold = held.clone();
        sold.position.as_mut().unwrap().qty = 0;
        let c = risk_cells(&e, &view, &sold);
        assert_eq!((c[1].text.as_str(), c[1].color), ("-50%", Some(theme::WARN)));
        assert_eq!(
            c[1].hover,
            "基准 2,000 股\n换日 2026-11-10 08:00:03.000\n目前 0 股\n风控记录 2,300 股\n在途买入 300 股 / 在途卖出 0 股\n(0 – 1,000) ÷ (3,000 – 1,000) = -50%"
        );
        // A plan of another day: grey, and the hover says it waits for the day's baseline.
        let c = risk_cells(
            &e,
            &RiskView {
                plan: &plan,
                stale: true,
            },
            &held,
        );
        assert!(
            c.iter()
                .all(|c| c.color == Some(theme::HINT) && c.hover.starts_with("待换日同步\n")),
            "{c:?}"
        );
        // English units.
        let c = risk_cells(&env(&EN, Lang::En, &state), &view, &held);
        assert!(c[1].hover.starts_with("Base 2,000 shares\n"), "{}", c[1].hover);
    }

    #[test]
    fn a_side_without_a_level_reads_as_no_limit() {
        let state = PositionsState::default();
        let e = env(&ZH_CN, Lang::ZhCn, &state);
        let plan = risk_plan(RISK_DAY, true);
        let open = |lower: bool, upper: bool| {
            let mut p = plan.clone();
            for s in p.symbols.iter_mut().filter(|s| s.symbol == "600519") {
                if lower {
                    (s.lower, s.lower_input) = (0, LevelBound::NONE);
                }
                if upper {
                    (s.upper, s.upper_input) = (i64::MAX, LevelBound::Pct { bp: 0 });
                }
                (s.source, s.set_us) = (SettingSource::Manager, 1_794_281_520_000_000);
            }
            p
        };
        let held = row(TradeClass::Cash, at_1710(), Some(snapshot()));
        let at = |p: &RiskPlan| risk_cells(&e, &RiskView { plan: p, stale: false }, &held);
        // An upper level only (an A-share position without a lower level): `≤ 30`, no current level.
        let c = at(&open(true, false));
        assert_eq!(
            (texts(&c), c.clone().map(|c| c.centered)),
            (vec!["≤ 30", "无"], [false, true])
        );
        assert!(
            c[0].hover
                .starts_with("下限 不限\n来源 经理人\n设置时间 2026-11-10 11:32:00.000\n上限 3,000 股"),
            "{}",
            c[0].hover
        );
        assert!(!c[1].hover.contains('÷'), "no formula without a range: {}", c[1].hover);
        // A lower level only: `≥ 10`.
        let c = at(&open(false, true));
        assert_eq!(texts(&c), ["≥ 10", "无"]);
        assert!(
            c[0].hover
                .ends_with("\n上限 不限\n来源 经理人\n设置时间 2026-11-10 11:32:00.000"),
            "{}",
            c[0].hover
        );
        // Neither: `不限`, centred.
        let c = at(&open(true, true));
        assert_eq!(
            (texts(&c), c.clone().map(|c| c.centered)),
            (vec!["不限", "无"], [true, true])
        );
        assert_eq!(range_text(&EN, &open(true, true).symbols[1]).0, "No limit");
        // FX without a lower level: `i64::MIN` on the wire, `≤` the upper level.
        let mut fx = plan.symbols[2].clone();
        (fx.lower, fx.lower_input) = (i64::MIN, LevelBound::NONE);
        assert_eq!(range_text(&ZH_CN, &fx), ("≤ 300,000".to_string(), false));
    }

    #[test]
    fn the_current_level_is_the_whole_percent_of_the_range() {
        assert_eq!(
            (
                level_pct(600, 300, 900),
                level_pct(2_300, 1_000, 3_000),
                level_pct(0, 300, 900)
            ),
            (Some(50), Some(65), Some(-50))
        );
        assert_eq!(
            (
                level_pct(900, 300, 900),
                level_pct(1_200, 300, 900),
                level_pct(300, 300, 900)
            ),
            (Some(100), Some(150), Some(0))
        );
        assert_eq!(
            (level_pct(1, 0, 3), level_pct(2, 0, 3), level_pct(-1, 0, 8)),
            (Some(33), Some(67), Some(-13)),
            "half away from zero"
        );
        assert_eq!((level_pct(5, 3, 3), level_pct(5, 4, 3)), (None, None), "no range");
        assert_eq!(
            (signed_int(-1_000), signed_int(2_300)),
            ("(-1,000)".to_string(), "2,300".to_string())
        );
    }

    #[test]
    fn hover_formulas_put_negatives_in_parentheses_and_shares_of_the_base() {
        assert_eq!(
            (vs_base_bp(3_000, 2_000), vs_base_bp(1_500, -1_000), vs_base_bp(1, 0)),
            (Some(5_000), Some(25_000), None)
        );
        assert_eq!(
            (vs_base_bp(1, 3), vs_base_bp(2, 3), vs_base_bp(-150_000, -100_000)),
            (Some(-6_667), Some(-3_333), Some(-5_000))
        );
        assert_eq!(
            (signed_pct(5_000), signed_pct(-5_000), signed_pct(0)),
            ("+50.00%".to_string(), "-50.00%".to_string(), "0.00%".to_string())
        );
        // A quantity set against a base: its share of the base after it.
        let mut s = risk_plan(RISK_DAY, true).symbols[1].clone();
        s.upper_input = LevelBound::Qty { qty: 3_500 };
        assert_eq!(
            level_hover(&ZH_CN, TZ, "上限", &s, 3_500, s.upper_input, "股"),
            "上限 3,500 股\n设置 3,500 股（相对基准 +75.00%）\n来源 默认"
        );
        assert_eq!(with_unit(-1_234, ""), "-1,234");
    }

    #[test]
    fn the_risk_status_says_why_there_is_no_plan() {
        let z = &ZH_CN;
        assert_eq!(risk_status(z, &RiskState::default()), None);
        assert_eq!(risk_status(z, &risk_state(0, Some(risk_plan(RISK_DAY, true)))), None);
        assert_eq!(
            risk_status(z, &risk_state(4004, None)),
            Some(("服务器未提供风控".to_string(), false))
        );
        assert_eq!(
            risk_status(z, &risk_state(6000, None)),
            Some(("风控服务暂不可用 (6000 service_not_ready)".to_string(), true))
        );
        assert_eq!(
            risk_status(z, &risk_state(0, None)),
            Some(("风控回答无法读取".to_string(), true))
        );
        let mut timed_out = RiskState::default();
        timed_out.on_timeout();
        assert_eq!(risk_status(z, &timed_out), Some(("风控查询超时".to_string(), true)));
        assert_eq!(
            risk_status(&EN, &risk_state(4004, None)).unwrap().0,
            "The server does not provide risk control"
        );
    }
}
