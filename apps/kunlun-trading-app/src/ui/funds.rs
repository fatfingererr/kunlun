//! Funds tab (`资金`), right of the plan tab: the account's trading limits of the day, one row per
//! currency pool of the risk plan ([`risk_table`]):
//!
//! ```text
//!  币别         额度          已用         剩余
//! 人民币    600,000.00    510,000.00    90,000.00
//!  美元      95,000.00      5,424.00    89,576.00
//! ```
//!
//! - The currency is named in the interface's language ([`ccy_name`]: `人民币`, `美元`, …), the
//!   amounts right-aligned under centred headers. `剩余` at or below zero is in the warning colour.
//! - Hovering the currency or the limit shows the baseline cash, what was deducted from it and
//!   transferred since, the effective baseline, the limit as set, its source and time, the markets of
//!   the pool, a market of it in shadow mode (`（外汇 试运行）`), and when the day's baseline was taken
//!   (`换日 08:00:03`). While the plan is not of today's risk day with its baseline every figure is
//!   grey and that hover starts with `待换日同步` and the day of the figures.
//! - At the top `设置` picks the columns shown ([`super::columns`]); the currency always shows.
//!   `导出` right of it copies or saves the table as it is shown ([`export_sheet`], [`super::export`]).
//! - Above the table the line of the plan tab says why there is no plan to show, or why the last
//!   query failed ([`super::plan::risk_status`]); a failure leaves the last plan shown. With nothing
//!   to list and nothing to say, the tab says `暂无资金额度`.
//!
//! The plan is read with the positions ([`crate::model::positions::RefreshSchedule`]); the tab asks
//! for nothing itself.

use egui::{Grid, ScrollArea, Ui};
use kunlun_client::{Ccy, Describe, Lang, LimitInput, Market, RiskPlan, RiskPlanPool};

use super::columns::{settings_row, Group};
use super::export::{hint_note, of_cell, sheet, warn_note, ExportTab};
use super::plan::{risk_status, source_text};
use super::positions::Cell;
use super::{error, header_row, hint};
use crate::app::TradingApp;
use crate::i18n::Texts;
use crate::model::columns::{pick, Table, FUND_COLUMNS};
use crate::model::export::{Note, Section, Sheet};
use crate::model::money::grouped;
use crate::model::positions::shanghai_day;
use crate::model::risk::{is_current, shadow_markets};
use crate::model::targets::pct_text;
use crate::model::timefmt::{date_time, now_us, time_of_day};
use crate::theme;

/// Draws the funds tab.
pub fn show(app: &mut TradingApp, ui: &mut Ui) {
    let t = app.t();
    if let Some(pick) = settings_row(
        app,
        ui,
        &[Group {
            table: Table::Funds,
            title: None,
            headers: &risk_headers(t),
        }],
    ) {
        super::export::act(app, ui.ctx(), pick, ExportTab::Funds, export_sheet);
    }
    let shown = app.hidden_columns.mask(Table::Funds, &FUND_COLUMNS);
    let today = shanghai_day(now_us()).unwrap_or_default();
    let risk = &app.positions.risk;
    let status = risk_status(t, risk);
    if let Some((text, failed)) = &status {
        if *failed {
            error(ui, text);
        } else {
            hint(ui, text);
        }
    }
    let rows = risk
        .plan()
        .map(|plan| risk_table(t, app.lang, &app.cfg.tz, plan, is_current(plan, today)))
        .unwrap_or_default();
    if rows.is_empty() {
        if status.is_none() {
            hint(ui, t.funds_empty);
        }
        return;
    }
    ScrollArea::both()
        .id_salt("funds")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            Grid::new("funds").striped(true).spacing([24.0, 4.0]).show(ui, |ui| {
                header_row(ui, &pick(&risk_headers(t), &shown), &[]);
                for row in rows {
                    for cell in pick(&row, &shown) {
                        cell.draw(ui);
                    }
                    ui.end_row();
                }
            });
        });
}

/// What the tab exports ([`super::export`]): why there is no plan to show or its query failed, and
/// the table with the columns shown; `暂无资金额度` without pools and without a reason.
pub(crate) fn export_sheet(app: &TradingApp) -> Sheet {
    let t = app.t();
    let shown = app.hidden_columns.mask(Table::Funds, &FUND_COLUMNS);
    let risk = &app.positions.risk;
    let today = shanghai_day(now_us()).unwrap_or_default();
    let status = risk_status(t, risk);
    let mut notes: Vec<Note> = status
        .iter()
        .map(|(text, failed)| {
            if *failed {
                warn_note(text.as_str())
            } else {
                hint_note(text.as_str())
            }
        })
        .collect();
    let rows = risk
        .plan()
        .map(|plan| risk_table(t, app.lang, &app.cfg.tz, plan, is_current(plan, today)))
        .unwrap_or_default();
    let mut sections = Vec::new();
    if rows.is_empty() {
        if status.is_none() {
            notes.push(hint_note(t.funds_empty));
        }
    } else {
        let headers = pick(&risk_headers(t), &shown).into_iter().map(str::to_string).collect();
        let cells = rows
            .iter()
            .map(|row| pick(row, &shown).iter().map(of_cell).collect())
            .collect();
        sections.push(Section::new(headers, cells));
    }
    sheet(app, t.tab_funds, notes, sections)
}

/// The headers of the table: `币别`, `额度`, `已用`, `剩余`.
pub(crate) fn risk_headers(t: &Texts) -> [&'static str; 4] {
    [t.risk_col_ccy, t.risk_limit, t.risk_used, t.risk_remaining]
}

/// The rows of the table of `plan`, one per pool: the currency's name, `额度`, `已用`, `剩余`
/// (warning colour at or below zero). The currency and the limit say on hover what the pool is made
/// of ([`pool_hover`]), a market of it in shadow mode, and when the day's baseline was taken
/// (`换日 08:00:03`), or, for a plan that is not `current`, that it waits for it (`待换日同步`) and
/// the day of its figures, which are grey.
pub(crate) fn risk_table(t: &Texts, lang: Lang, tz: &str, plan: &RiskPlan, current: bool) -> Vec<[Cell; 4]> {
    let day = if current {
        let at = u64::try_from(plan.header.synced_us).unwrap_or(0);
        format!("{} {}", t.risk_synced, time_of_day(at, tz))
    } else {
        let of = plan.header.day.map_or_else(|| t.none.to_string(), |d| d.to_string());
        format!("{}\n{}", t.risk_waiting_sync, t.risk_previous_day.replace("{day}", &of))
    };
    let grey = (!current).then_some(theme::HINT);
    plan.pools
        .iter()
        .map(|p| {
            let mut hover = vec![pool_hover(t, lang, tz, p)];
            let shadow = shadow_markets(plan, &p.markets);
            if !shadow.is_empty() {
                hover.push(t.risk_shadow.replace("{markets}", &market_names(lang, &shadow)));
            }
            if current {
                hover.push(day.clone());
            } else {
                hover.insert(0, day.clone());
            }
            let hover = hover.join("\n");
            let left = if current && !p.remaining.is_positive() {
                Some(theme::WARN)
            } else {
                grey
            };
            [
                Cell::label(ccy_name(lang, p.ccy)).color(grey).hover(hover.clone()),
                Cell::number(grouped(p.limit)).color(grey).hover(hover),
                Cell::number(grouped(p.used)).color(grey),
                Cell::number(grouped(p.remaining)).color(left),
            ]
        })
        .collect()
}

/// The name of a currency in `lang`: `人民币`, `美元`, `港元`, `欧元`, `日元`, `英镑`
/// (`Chinese yuan`, `US dollar`, …); its code for any other.
pub(crate) fn ccy_name(lang: Lang, ccy: Ccy) -> String {
    let code = ccy.to_string();
    let name = match (lang, code.as_str()) {
        (Lang::ZhCn, "CNY") => "人民币",
        (Lang::ZhCn, "USD") => "美元",
        (Lang::ZhCn, "HKD") => "港元",
        (Lang::ZhCn, "EUR") => "欧元",
        (Lang::ZhCn, "JPY") => "日元",
        (Lang::ZhCn, "GBP") => "英镑",
        (Lang::En, "CNY") => "Chinese yuan",
        (Lang::En, "USD") => "US dollar",
        (Lang::En, "HKD") => "Hong Kong dollar",
        (Lang::En, "EUR") => "Euro",
        (Lang::En, "JPY") => "Japanese yen",
        (Lang::En, "GBP") => "British pound",
        _ => return code,
    };
    name.to_string()
}

/// `A股、外汇` (`China A-shares, FX`).
fn market_names(lang: Lang, markets: &[Market]) -> String {
    let names: Vec<&str> = markets.iter().map(|m| m.describe(lang)).collect();
    names.join(if lang == Lang::ZhCn { "、" } else { ", " })
}

/// What a pool is made of: the baseline cash, the unrealized loss deducted from it and the
/// transfers since (when there are), the effective baseline, the limit as set, its source and time,
/// whether an amount set was cut to the baseline, and the markets that use it.
pub(crate) fn pool_hover(t: &Texts, lang: Lang, tz: &str, p: &RiskPlanPool) -> String {
    let mut lines = vec![format!("{} {}", t.risk_base_cash, grouped(p.base_cash))];
    if !p.adj_margin.is_zero() {
        lines.push(format!("{} {}", t.risk_adj_margin, grouped(p.adj_margin)));
    }
    if !p.adj_funding.is_zero() {
        lines.push(format!("{} {}", t.risk_adj_funding, grouped(p.adj_funding)));
    }
    if !p.adj_margin.is_zero() || !p.adj_funding.is_zero() {
        lines.push(format!("{} {}", t.risk_effective_base, grouped(p.effective_base())));
    }
    let set = match p.limit_input {
        LimitInput::Pct { bp } => pct_text(i64::from(bp)),
        LimitInput::Amount { amount } => grouped(amount),
    };
    lines.push(format!("{} {set}", t.risk_limit_set));
    lines.push(format!("{} {}", t.risk_source, source_text(t, p.source)));
    if p.set_us > 0 {
        lines.push(format!("{} {}", t.pos_set_at, date_time(p.set_us.unsigned_abs(), tz)));
    }
    if p.clamped {
        lines.push(t.risk_clamped.to_string());
    }
    if !p.markets.is_empty() {
        lines.push(format!("{} {}", t.risk_markets, market_names(lang, &p.markets)));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{EN, ZH_CN};
    use crate::model::risk::tests::{plan as risk_plan, pool, DAY as RISK_DAY};
    use crate::ui::positions::tests::{amt, TZ};

    fn texts(cells: &[Cell]) -> Vec<&str> {
        cells.iter().map(|c| c.text.as_str()).collect()
    }

    #[test]
    fn the_funds_tab_is_a_table_of_the_pools() {
        let z = &ZH_CN;
        let plan = risk_plan(RISK_DAY, true);
        assert_eq!(risk_headers(z), ["币别", "额度", "已用", "剩余"]);
        assert_eq!(risk_headers(&EN), ["Currency", "Limit", "Used", "Left"]);
        assert_eq!(
            (z.tab_funds, EN.tab_funds, z.funds_empty, EN.funds_empty),
            ("资金", "Funds", "暂无资金额度", "No trading limits")
        );
        let rows = risk_table(z, Lang::ZhCn, TZ, &plan, true);
        let shown: Vec<Vec<&str>> = rows.iter().map(|r| texts(r)).collect();
        assert_eq!(
            shown,
            [
                vec!["人民币", "600,000.00", "510,000.00", "90,000.00"],
                vec!["美元", "95,000.00", "5,424.00", "89,576.00"]
            ]
        );
        assert!(rows.iter().flatten().all(|c| c.color.is_none()), "{rows:?}");
        assert!(
            !rows[0][0].number && rows[0][1..].iter().all(|c| c.number),
            "amounts right-aligned"
        );
        // The pool on hover, a market in shadow mode, and when the day started.
        assert_eq!(
            rows[0][1].hover,
            "基准现金 1,200,000.00\n额度设置 50.00%\n来源 经理人\n适用市场 A股\n换日 08:00:03"
        );
        assert_eq!(
            rows[1][0].hover,
            "基准现金 95,000.00\n额度设置 100.00%\n来源 默认\n适用市场 外汇\n（外汇 试运行）\n换日 08:00:03"
        );
        assert_eq!((rows[0][2].hover.as_str(), rows[0][3].hover.as_str()), ("", ""));
        let en = risk_table(&EN, Lang::En, TZ, &plan, true);
        assert_eq!(texts(&en[1]), ["US dollar", "95,000.00", "5,424.00", "89,576.00"]);
        assert!(
            en[1][0].hover.ends_with("\n(FX trial run)\nDay started 08:00:03"),
            "{}",
            en[1][0].hover
        );
        // Currency names, the code for any other.
        assert_eq!(
            (
                ccy_name(Lang::ZhCn, Ccy::CNY),
                ccy_name(Lang::ZhCn, Ccy::new("HKD").unwrap()),
                ccy_name(Lang::En, Ccy::new("EUR").unwrap())
            ),
            ("人民币".to_string(), "港元".to_string(), "Euro".to_string())
        );
        assert_eq!(ccy_name(Lang::ZhCn, Ccy::new("CHF").unwrap()), "CHF");
        // Nothing left: the warning colour.
        let mut spent = plan.clone();
        spent.pools[0] = pool(
            Ccy::CNY,
            &[Market::CnA],
            "1200000",
            LimitInput::Pct { bp: 5_000 },
            "600000",
            "607850",
        );
        let rows = risk_table(z, Lang::ZhCn, TZ, &spent, true);
        assert_eq!(
            (rows[0][3].text.as_str(), rows[0][3].color),
            ("-7,850.00", Some(theme::WARN))
        );
        // A plan of another day: grey, and its hover says it waits for the day's baseline.
        let rows = risk_table(z, Lang::ZhCn, TZ, &risk_plan(RISK_DAY - 1, true), false);
        assert!(rows[0].iter().all(|c| c.color == Some(theme::HINT)), "{:?}", rows[0]);
        assert!(
            rows[0][0]
                .hover
                .starts_with("待换日同步\n以下为 2026-11-09 的数据\n基准现金"),
            "{}",
            rows[0][0].hover
        );
        // Adjustments, a clamped amount and the time it was set.
        let mut adjusted = pool(
            Ccy::USD,
            &[Market::Fx],
            "100000",
            LimitInput::Amount { amount: amt("200000") },
            "95000",
            "0",
        );
        (
            adjusted.adj_margin,
            adjusted.adj_funding,
            adjusted.clamped,
            adjusted.set_us,
        ) = (amt("5000"), amt("-10000"), true, 1_794_281_520_000_000);
        assert_eq!(
            pool_hover(z, Lang::ZhCn, TZ, &adjusted),
            "基准现金 100,000.00\n扣除未实现亏损 5,000.00\n换日后划拨 -10,000.00\n有效基准 85,000.00\n额度设置 200,000.00\n来源 经理人\n设置时间 2026-11-10 11:32:00.000\n设置金额超过有效基准，按有效基准计\n适用市场 外汇"
        );
        // FX in shadow mode without a symbol row: its pool still says so; without the market items
        // its mode is not known.
        let mut no_rows = plan.clone();
        no_rows.symbols.retain(|s| s.market == Market::CnA);
        assert!(risk_table(z, Lang::ZhCn, TZ, &no_rows, true)[1][0]
            .hover
            .contains("\n（外汇 试运行）\n"));
        no_rows.markets.clear();
        assert!(
            !risk_table(z, Lang::ZhCn, TZ, &no_rows, true)[1][0]
                .hover
                .contains("试运行"),
            "no trial run named"
        );
        // Without pools: no table.
        let mut bare = plan.clone();
        bare.pools.clear();
        assert!(risk_table(z, Lang::ZhCn, TZ, &bare, true).is_empty());
    }
}
