//! The target dialog of an A-share symbol ([`window`]), an `egui::Window` opened with `计` on the
//! positions and plan tabs, for the row's symbol, or with the plan tab's `＋目标`, for a new target
//! ([`crate::model::target_dialog`] holds its state):
//!
//! ```text
//! ┌ 目标 600519 ───────────────────────────────────────────┐
//! │ 代码      [ 600519 ]                    (＋目标 only)     │
//! │ 方向      (•) 买入  ( ) 卖出                              │
//! │ 目标金额  [ 3,000,000.00      ] CNY                       │
//! │ 备注      [ 分三天建仓        ] （选填）                  │
//! │ 试算                                                      │
//! │ 标价      1710.00 10:35                                   │
//! │ 目标数量  18 手  预估成交额 3,078,000.00                  │
//! │ 占账户    51.40% (总资产 5,988,000.00)                    │
//! │ 今日成交  1,362,600.00 / 8 手  完成率 45%                 │
//! │ 在途      买入 2 手 342,000.00                            │
//! │ 差额      1,295,400.00 / 8 手（已扣在途）                 │
//! │ 目标日    2026-11-10 (明日)                               │
//! │ 上次调整  10:12 卖出 500,000.00                           │
//! │ [保存]  [清除目标]  [取消]                                │
//! └───────────────────────────────────────────────────────────┘
//! ```
//!
//! A dialog for a new target has the `代码` field, which starts with the new order form's A-share
//! symbol or empty; the title carries the symbol once the code names one, and under the field
//! `须为 6 位 A 股代码` says why a code typed names none, or the instrument master's name of the code
//! (`贵州茅台 (600519) · 上证主板`) once it names one the master lists. The title names the symbol
//! as `目标 贵州茅台 (600519)`, the code alone without the master's name. Without a symbol the preview is empty and
//! the buttons are off. The window subscribes the market data of its symbol while it is open
//! ([`TradingApp::sync_dialog_market`]), so the preview has the symbol's mark.
//!
//! The preview follows the side and the amount typed: the working orders, the completion with its
//! `*`, and the gap are those of that side. The target quantity is worked out at the plan's
//! previous close, as on the plan tab ([`crate::model::plan_price`]); before any price of the
//! symbol is known it says `等待标价`; saving does not wait for it, a target being an amount.
//! Hovering the target quantity shows its shares, the price it is computed with, the day that
//! price is the previous close of and where it comes from, the working orders the other
//! side's, the last change the target day, when it was set, the target before it, its source and
//! note.
//! A share of the equity above 100% is in the warning colour with `超过账户总资产`, and a sell
//! target with nothing to sell says `无可卖持仓`; neither stops saving. The target day and the last
//! change are those of the symbol's target the dialog is based on; the target day of a new target
//! is decided by the server.
//!
//! While a change waits for its answer the fields and buttons are off and a spinner turns; what
//! became of it shows under the preview ([`outcome_text`]). Hovering a disabled button says why
//! ([`blocked_text`]). The window's close button and `取消` close the dialog; an answer that comes
//! later still updates the positions and plan tabs.

use egui::{Button, Color32, Grid, Id, RichText, TextEdit, Ui};
use kunlun_client::i18n::describe_reject_code;
use kunlun_client::{Describe, Lang, Market, Side, MAX_TARGET_NOTE_LEN};

use super::order_form::suggestion_text;
use super::plan::plan_price_hover;
use super::positions::{last_text, working_text};
use super::{code_label, error, error_summary, field_check, field_error, hint, price_in};
use crate::app::TradingApp;
use crate::i18n::Texts;
use crate::model::market::bar_time_label;
use crate::model::money::grouped;
use crate::model::positions::{shanghai_day, PositionRow, PositionsState};
use crate::model::target_dialog::{
    Blocked, ChangeKind, DialogInputs, Preview, RefuseReason, TargetDialog, TargetOutcome,
};
use crate::model::targets::{day_of, pct_text, signed_lots, target_marker, Legs, TargetFigures};
use crate::model::timefmt::{date_time, now_us};
use crate::model::working::opposite;
use crate::theme;

/// Width of the dialog.
const WIDTH: f32 = 440.0;

/// What a button of the dialog asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pick {
    Change(ChangeKind),
    Cancel,
}

/// What one frame of the dialog reads besides the dialog itself.
struct Frame<'a> {
    t: &'static Texts,
    lang: Lang,
    inputs: DialogInputs,
    /// The symbol's positions row (its mark)
    row: PositionRow,
    /// Whether the server serves targets
    served: bool,
    /// Shanghai day (`YYYYMMDD`)
    today: u32,
    now_us: u64,
    tz: &'a str,
    /// The symbol's name and board as the instrument master gives them (`贵州茅台 (600519) · 上证主板`)
    listed: Option<String>,
}

/// One line of the preview.
struct Line {
    label: &'static str,
    text: String,
    color: Option<Color32>,
    hover: String,
}

impl Line {
    fn new(label: &'static str, text: String) -> Line {
        Line {
            label,
            text,
            color: None,
            hover: String::new(),
        }
    }

    fn color(self, color: Option<Color32>) -> Line {
        Line { color, ..self }
    }

    fn hover(self, hover: String) -> Line {
        Line { hover, ..self }
    }
}

/// Draws the target dialog while one is open.
pub fn window(app: &mut TradingApp, ctx: &egui::Context) {
    let Some((symbol, side)) = app
        .target_dialog
        .as_ref()
        .map(|d| (d.symbol().map(str::to_string), d.side))
    else {
        return;
    };
    let now = now_us();
    // Without a symbol nothing is previewed; the inputs of no symbol are empty.
    let (inputs, row) = app.dialog_inputs(symbol.as_deref().unwrap_or_default(), side, now);
    let tz = app.cfg.tz.clone();
    let frame = Frame {
        t: app.t(),
        lang: app.lang,
        inputs,
        row,
        served: app.positions.targets_served(),
        today: shanghai_day(now).unwrap_or_default(),
        now_us: now,
        tz: &tz,
        listed: symbol
            .as_deref()
            .and_then(|s| app.instruments.get(s))
            .map(|item| suggestion_text(app.lang, item)),
    };
    let title = match &symbol {
        Some(s) => format!("{} {}", frame.t.tgt_title, app.instruments.label(s)),
        None => frame.t.tgt_title.to_string(),
    };
    let positions = &app.positions;
    let Some(dialog) = app.target_dialog.as_mut() else {
        return;
    };
    let mut open = true;
    let mut pick = None;
    egui::Window::new(title)
        .id(Id::new("target_dialog"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(WIDTH)
        .show(ctx, |ui| {
            pick = body(ui, &frame, dialog, positions);
        });
    match pick {
        Some(Pick::Change(kind)) => app.send_target_change(kind, now),
        Some(Pick::Cancel) => app.target_dialog = None,
        None if !open => app.target_dialog = None,
        None => {}
    }
}

/// The dialog's fields, preview, messages and buttons; returns the button clicked. A code typed
/// is based on its symbol's row of `positions`' targets answer.
fn body(ui: &mut Ui, f: &Frame<'_>, d: &mut TargetDialog, positions: &PositionsState) -> Option<Pick> {
    let t = f.t;
    let pending = d.pending().is_some();
    Grid::new("target_dialog_fields")
        .num_columns(2)
        .spacing([8.0, 6.0])
        .show(ui, |ui| {
            if let Some(code) = d.code().map(str::to_string) {
                ui.label(t.pos_col_symbol);
                ui.vertical(|ui| {
                    let mut text = code;
                    let edit = ui.add_enabled(
                        !pending,
                        TextEdit::singleline(&mut text).hint_text("600519").desired_width(100.0),
                    );
                    if edit.changed() {
                        d.set_code(text, |s| positions.target_of(Market::CnA, s).cloned());
                    }
                    if let Some(e) = code_error(t, d) {
                        error(ui, e);
                    } else if let Some(listed) = &f.listed {
                        hint(ui, listed.as_str());
                    }
                });
                ui.end_row();
            }

            ui.label(t.tgt_side);
            ui.add_enabled_ui(!pending, |ui| {
                ui.horizontal(|ui| {
                    for s in [Side::Buy, Side::Sell] {
                        ui.radio_value(
                            &mut d.side,
                            s,
                            RichText::new(s.describe(f.lang)).color(theme::side(Some(s))),
                        );
                    }
                });
            });
            ui.end_row();

            ui.label(t.pos_col_target_amount);
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    let edit = ui.add_enabled(
                        !pending,
                        TextEdit::singleline(&mut d.amount_text)
                            .hint_text("3,000,000.00")
                            .desired_width(180.0),
                    );
                    if edit.lost_focus() {
                        d.tidy_amount();
                    }
                    ui.label("CNY");
                });
                field_check(ui, t, &d.amount_text, &d.amount());
            });
            ui.end_row();

            ui.label(t.pos_note);
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.add_enabled(!pending, TextEdit::singleline(&mut d.note).desired_width(180.0));
                    hint(ui, t.tgt_optional);
                });
                if d.note_too_long() {
                    error(ui, note_error(t));
                }
            });
            ui.end_row();
        });
    ui.separator();
    ui.label(RichText::new(t.tgt_preview).strong());
    let preview = d.preview(&f.inputs);
    Grid::new("target_dialog_preview")
        .num_columns(2)
        .spacing([8.0, 4.0])
        .show(ui, |ui| {
            for line in preview_lines(f, d, &preview) {
                ui.label(line.label);
                let mut text = RichText::new(line.text).monospace();
                if let Some(c) = line.color {
                    text = text.color(c);
                }
                let shown = ui.label(text);
                if !line.hover.is_empty() {
                    shown.on_hover_text(line.hover);
                }
                ui.end_row();
            }
        });
    if preview.nothing_to_sell {
        error(ui, t.pos_nothing_to_sell);
    }
    if preview.over_equity {
        error(ui, t.tgt_over_equity);
    }
    if !f.served {
        hint(ui, t.pos_targets_off);
    }
    if let Some(o) = d.outcome() {
        let color = if matches!(o, TargetOutcome::Conflict) {
            theme::PENDING
        } else {
            theme::WARN
        };
        ui.label(RichText::new(outcome_text(t, f.lang, o)).color(color));
    }
    ui.add_space(4.0);
    let mut pick = None;
    ui.horizontal(|ui| {
        for (kind, label) in [(ChangeKind::Save, t.tgt_save), (ChangeKind::Clear, t.tgt_clear)] {
            let block = d.blocked(kind, f.served);
            let button = ui.add_enabled(block.is_none(), Button::new(RichText::new(label).strong()));
            if button.clicked() {
                pick = Some(Pick::Change(kind));
            }
            if let Some(b) = block {
                button.on_disabled_hover_text(blocked_text(t, b));
            }
        }
        if ui.button(t.tgt_cancel).clicked() {
            pick = Some(Pick::Cancel);
        }
        if pending {
            ui.spinner();
            hint(ui, t.tgt_saving);
        }
    });
    pick
}

/// Under the code field: why a code typed names no symbol; nothing while the field is empty.
pub(crate) fn code_error(t: &Texts, d: &TargetDialog) -> Option<&'static str> {
    (d.code_blocked() == Some(Blocked::NotAShare)).then_some(t.tgt_code_not_a_share)
}

/// `最多 64 字节`.
fn note_error(t: &Texts) -> String {
    t.tgt_note_too_long.replace("{max}", &MAX_TARGET_NOTE_LEN.to_string())
}

/// `目标未保存：{reason}`.
fn not_saved(t: &Texts, reason: &str) -> String {
    format!("{}{}{reason}", t.tgt_not_saved, t.colon)
}

/// A status in words with its code: `目标不被允许… (5014 target_rejected)`.
fn status_text(lang: Lang, code: u16) -> String {
    format!("{} ({})", describe_reject_code(code, lang), code_label(code))
}

/// What became of the last change, in words.
pub(crate) fn outcome_text(t: &Texts, lang: Lang, o: &TargetOutcome) -> String {
    match o {
        TargetOutcome::Conflict => t.tgt_conflict.to_string(),
        TargetOutcome::Refused(RefuseReason::Market) => not_saved(t, t.tgt_reason_market),
        TargetOutcome::Refused(RefuseReason::Amount) => not_saved(t, t.tgt_reason_amount),
        TargetOutcome::Refused(RefuseReason::Count) => not_saved(t, t.tgt_reason_count),
        TargetOutcome::Refused(RefuseReason::Other(code)) | TargetOutcome::Failed(code) => {
            not_saved(t, &status_text(lang, *code))
        }
        TargetOutcome::Unavailable(Some(code)) => {
            not_saved(t, &format!("{} ({})", t.pos_unavailable, code_label(*code)))
        }
        TargetOutcome::Unavailable(None) => not_saved(t, t.pos_unavailable),
        TargetOutcome::Unsupported => t.tgt_unsupported.to_string(),
        TargetOutcome::Error(e) => not_saved(t, &error_summary(lang, e)),
    }
}

/// Why a button of the dialog is off, in words.
pub(crate) fn blocked_text(t: &Texts, b: Blocked) -> String {
    match b {
        Blocked::Pending => t.tgt_saving.to_string(),
        Blocked::NotServed => t.pos_targets_off.to_string(),
        Blocked::NoCode => format!("{}{}{}", t.pos_col_symbol, t.colon, t.err_required),
        Blocked::NotAShare => format!("{}{}{}", t.pos_col_symbol, t.colon, t.tgt_code_not_a_share),
        Blocked::Amount(e) => format!("{}{}{}", t.pos_col_target_amount, t.colon, field_error(t, e)),
        Blocked::NoteTooLong => format!("{}{}{}", t.pos_note, t.colon, note_error(t)),
        Blocked::NoTarget => t.tgt_no_target.to_string(),
    }
}

/// `8 手`, or `—`.
fn lots_text(t: &Texts, shares: Option<i64>) -> String {
    shares.map_or_else(|| t.none.to_string(), |s| format!("{} {}", signed_lots(s), t.pos_lots))
}

/// What was bought and sold on the target day: `买入 10 手 1,705,000.00`, `卖出 2 手 342,400.00`.
fn legs_text(t: &Texts, lang: Lang, legs: &Legs) -> String {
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

/// The target quantity's hover: the shares, the price they are worked out at, and the day that
/// price is the previous close of with where it comes from ([`plan_price_hover`]).
fn qty_hover(f: &Frame<'_>, fig: &TargetFigures) -> String {
    let t = f.t;
    let mut lines = vec![
        format!("{} {}", t.pos_shares, fig.target_shares().unwrap_or_default()),
        format!("{} {}", t.pos_priced_at, price_in(fig.price, true)),
    ];
    if let Some(p) = &f.inputs.plan {
        lines.push(plan_price_hover(t, f.tz, p));
    }
    lines.join("\n")
}

/// The preview's lines, in order.
fn preview_lines(f: &Frame<'_>, d: &TargetDialog, p: &Preview) -> Vec<Line> {
    let t = f.t;
    let none = || t.none.to_string();
    let mut out =
        vec![Line::new(t.pos_col_last, last_text(t, &f.row, f.now_us)).color(f.row.live.stale.then_some(theme::HINT))];
    match &p.figures {
        Some(fig) => {
            let qty = match (fig.lots, fig.estimated_amount) {
                (Some(lots), Some(est)) => Line::new(
                    t.pos_col_target_qty,
                    format!("{lots} {}  {} {}", t.pos_lots, t.tgt_estimated, grouped(est)),
                )
                .hover(qty_hover(f, fig)),
                _ => Line::new(t.pos_col_target_qty, t.tgt_waiting_price.to_string()),
            };
            out.push(qty);
            let equity = f.inputs.equity.filter(|e| e.is_positive());
            let of_equity = match (p.of_equity_bp, equity) {
                (Some(bp), Some(e)) => format!("{} ({} {})", pct_text(bp), t.pos_equity, grouped(e)),
                _ => none(),
            };
            out.push(Line::new(t.tgt_of_equity, of_equity).color(p.over_equity.then_some(theme::WARN)));
            out.push(
                Line::new(
                    t.tgt_traded,
                    format!(
                        "{} / {}  {} {}",
                        grouped(fig.traded),
                        lots_text(t, Some(fig.traded_shares)),
                        t.pos_col_done,
                        fig.done_text()
                    ),
                )
                .hover(legs_text(t, f.lang, &fig.legs)),
            );
            let mut other = format!(
                "{} {}",
                t.pos_opposite,
                working_text(t, f.lang, opposite(fig.side), &fig.opposite)
            );
            if fig.same.estimated || fig.opposite.estimated {
                other = format!("{other}\n{}", t.pos_working_estimated);
            }
            out.push(Line::new(t.pos_working, working_text(t, f.lang, fig.side, &fig.same)).hover(other));
            out.push(Line::new(
                t.tgt_gap,
                format!(
                    "{} / {}{}",
                    grouped(fig.gap),
                    lots_text(t, fig.qty_gap),
                    t.tgt_after_working
                ),
            ));
        }
        None => {
            for label in [
                t.pos_col_target_qty,
                t.tgt_of_equity,
                t.tgt_traded,
                t.pos_working,
                t.tgt_gap,
            ] {
                out.push(Line::new(label, none()));
            }
        }
    }
    out.extend(base_lines(f, d));
    out
}

/// The target day and the last change of the target the dialog is based on.
fn base_lines(f: &Frame<'_>, d: &TargetDialog) -> [Line; 2] {
    let t = f.t;
    let row = d.row();
    let day = row.filter(|r| r.has_target()).map_or_else(
        || t.none.to_string(),
        |r| {
            let date =
                day_of(r.trading_day).map_or_else(|| r.trading_day.to_string(), |d| d.format("%Y-%m-%d").to_string());
            match target_marker(r.trading_day, f.today) {
                Some(m) => format!("{date} {}", m.label(t.pos_tomorrow)),
                None => date,
            }
        },
    );
    let change = match row.filter(|r| r.rev > 0 && r.set_us > 0) {
        Some(r) => {
            let at = u64::try_from(r.set_us).unwrap_or(0);
            let before = r.prev_side.map_or_else(
                || t.none.to_string(),
                |s| format!("{} {}", s.describe(f.lang), grouped(r.prev_amount)),
            );
            let mut hover = vec![
                format!("{} {}", t.pos_set_at, date_time(at, f.tz)),
                format!("{} {}", t.detail_source, r.source.as_str()),
            ];
            if !r.note.is_empty() {
                hover.push(format!("{} {}", t.pos_note, r.note));
            }
            Line::new(
                t.tgt_last_change,
                format!("{} {before}", bar_time_label(r.set_us, f.now_us)),
            )
            .hover(hover.join("\n"))
        }
        None => Line::new(t.tgt_last_change, t.none.to_string()),
    };
    [Line::new(t.pos_target_day, day), change]
}

#[cfg(test)]
mod tests {
    use kunlun_client::{Amount, Ccy, ClientError, Market, Price, TargetSnapshot, TargetSource, TradeClass};

    use super::*;
    use crate::i18n::{EN, ZH_CN};
    use crate::model::positions::{LiveFigures, PriceSource};
    use crate::model::working::Working;

    /// 2026-11-09 10:35 Shanghai.
    const NOW: u64 = 1_794_191_700_000_000;
    const DAY: u32 = 20_261_109;

    fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    /// A buy target of 3,000,000.00 set at 10:12, a sell target of 500,000.00 before it.
    fn base(day: u32) -> TargetSnapshot {
        TargetSnapshot {
            market: Market::CnA,
            symbol: "600519".into(),
            ccy: Ccy::CNY,
            trading_day: day,
            side: Some(Side::Buy),
            amount: amt("3000000"),
            rev: 3,
            set_us: (NOW - 23 * 60_000_000) as i64,
            set_session_id: 7,
            source: TargetSource::Client,
            prev_side: Some(Side::Sell),
            prev_amount: amt("500000"),
            legs_day: day,
            day_buy_qty: 1_000,
            day_buy_amt: amt("1705000"),
            day_sell_qty: 200,
            day_sell_amt: amt("342400"),
            note: "分三天建仓".into(),
        }
    }

    fn frame(t: &'static Texts, lang: Lang, same: Working) -> Frame<'static> {
        let live = LiveFigures {
            price: Some(px("1710.00")),
            source: PriceSource::Live,
            time_us: (NOW - 300_000_000) as i64,
            ..LiveFigures::default()
        };
        Frame {
            t,
            lang,
            inputs: DialogInputs {
                latest: Some(px("1710.00")),
                plan: crate::model::plan_price::tests::prev_close("1710.00"),
                legs: Legs::of(&base(DAY)),
                same,
                opposite: Working::default(),
                equity: Some(amt("5988000")),
                sellable: 1_600,
            },
            row: PositionRow {
                market: Market::CnA,
                symbol: "600519".into(),
                trade_class: TradeClass::Cash,
                ccy: Ccy::CNY,
                position: None,
                target: None,
                intraday: None,
                round: None,
                drawdown: None,
                live,
            },
            served: true,
            today: DAY,
            now_us: NOW,
            tz: "Asia/Shanghai",
            listed: None,
        }
    }

    fn texts_of(lines: &[Line]) -> Vec<(String, String)> {
        lines.iter().map(|l| (l.label.to_string(), l.text.clone())).collect()
    }

    #[test]
    fn the_preview_follows_example_2b() {
        let f = frame(
            &ZH_CN,
            Lang::ZhCn,
            Working {
                shares: 200,
                amount: amt("342000"),
                estimated: false,
            },
        );
        let d = TargetDialog::open("600519", Some(base(DAY + 1)));
        let lines = preview_lines(&f, &d, &d.preview(&f.inputs));
        let expect = [
            ("标价", "1710.00 10:30"),
            ("目标数量", "18 手  预估成交额 3,078,000.00"),
            ("占账户", "51.40% (总资产 5,988,000.00)"),
            ("今日成交", "1,362,600.00 / 8 手  完成率 45%"),
            ("在途", "买入 2 手 342,000.00"),
            ("差额", "1,295,400.00 / 8 手（已扣在途）"),
            ("目标日", "2026-11-10 (明日)"),
            ("上次调整", "10:12 卖出 500,000.00"),
        ];
        assert_eq!(texts_of(&lines), expect.map(|(l, t)| (l.to_string(), t.to_string())));
        assert_eq!(
            lines[1].hover,
            "股数 1800\n计算价格 1710.00\n2026-11-26 的昨收\n来源 行情"
        );
        assert_eq!(lines[3].hover, "买入 10 手 1,705,000.00\n卖出 2 手 342,400.00");
        assert_eq!(lines[4].hover, "反向在途 卖出 —");
        assert_eq!(
            lines[7].hover,
            "设置时间 2026-11-09 10:12:00.000\n来源 client\n备注 分三天建仓"
        );
        assert!(lines.iter().all(|l| l.color.is_none()));

        // A sell of 6,000,000.00: above the equity, signed by the sell side.
        let mut d = d;
        d.side = Side::Sell;
        d.amount_text = "6000000".into();
        let f = frame(&EN, Lang::En, Working::default());
        let p = d.preview(&f.inputs);
        let lines = preview_lines(&f, &d, &p);
        assert_eq!(lines[2].text, "102.81% (Equity 5,988,000.00)");
        assert_eq!(lines[2].color, Some(theme::WARN));
        assert_eq!(lines[3].text, "-1,362,600.00 / -8 lots  Done -22%");
        assert_eq!(
            (lines[6].label, lines[6].text.as_str()),
            ("Target day", "2026-11-10 (tomorrow)")
        );
    }

    #[test]
    fn without_an_amount_or_a_price_the_preview_shows_dashes() {
        let f = frame(&ZH_CN, Lang::ZhCn, Working::default());
        let d = TargetDialog::open("600000", None);
        let lines = preview_lines(&f, &d, &d.preview(&f.inputs));
        assert_eq!(lines.len(), 8);
        assert!(lines[1..].iter().all(|l| l.text == "—"), "{:?}", texts_of(&lines));
        // An amount without a price: the quantity waits for the mark, the rest as it is; saving
        // does not wait.
        let mut d = d;
        d.amount_text = "100,000".into();
        let mut f = f;
        (f.inputs.latest, f.inputs.plan) = (None, None);
        f.row.live = LiveFigures::default();
        let lines = preview_lines(&f, &d, &d.preview(&f.inputs));
        assert_eq!(
            (lines[0].text.as_str(), lines[1].text.as_str(), lines[1].hover.as_str()),
            ("—", "等待标价", "")
        );
        assert_eq!(lines[2].text, "—");
        assert_eq!(lines[3].text, "1,362,600.00 / 8 手  完成率 1362%");
        assert_eq!(d.blocked(ChangeKind::Save, true), None);
        assert_eq!(
            preview_lines(&frame(&EN, Lang::En, Working::default()), &d, &d.preview(&f.inputs))[1].text,
            "Waiting for the mark"
        );
    }

    #[test]
    fn a_new_target_names_its_code_and_previews_nothing_without_a_symbol() {
        let f = frame(&ZH_CN, Lang::ZhCn, Working::default());
        let no_row = |_: &str| None;
        // Empty: quiet under the field, the buttons say why, nothing previewed.
        let mut d = TargetDialog::new_target("", no_row);
        d.amount_text = "100,000".into();
        assert_eq!(code_error(&ZH_CN, &d), None);
        assert_eq!(
            blocked_text(&ZH_CN, d.blocked(ChangeKind::Save, true).unwrap()),
            "代码：必填"
        );
        let lines = preview_lines(&f, &d, &d.preview(&f.inputs));
        assert!(lines[1..].iter().all(|l| l.text == "—"), "{:?}", texts_of(&lines));
        // Not an A-share symbol: said under the field and on the buttons.
        d.set_code("60051".into(), no_row);
        assert_eq!(code_error(&ZH_CN, &d), Some("须为 6 位 A 股代码"));
        assert_eq!(
            blocked_text(&ZH_CN, d.blocked(ChangeKind::Save, true).unwrap()),
            "代码：须为 6 位 A 股代码"
        );
        assert_eq!(
            blocked_text(&EN, Blocked::NotAShare),
            "Symbol: Must be a 6-digit A-share symbol"
        );
        // A symbol: the preview as for any symbol.
        d.set_code("600519".into(), no_row);
        assert_eq!(
            (code_error(&ZH_CN, &d), d.blocked(ChangeKind::Save, true)),
            (None, None)
        );
        let lines = preview_lines(&f, &d, &d.preview(&f.inputs));
        assert_eq!(lines[1].text, "1 手  预估成交额 171,000.00");
    }

    #[test]
    fn outcomes_and_disabled_buttons_say_why() {
        let z = &ZH_CN;
        let zh = |o: TargetOutcome| outcome_text(z, Lang::ZhCn, &o);
        assert_eq!(zh(TargetOutcome::Conflict), "目标已被其他连接修改，已重新加载");
        assert_eq!(
            zh(TargetOutcome::Refused(RefuseReason::Market)),
            "目标未保存：仅支持 A 股"
        );
        assert_eq!(
            zh(TargetOutcome::Refused(RefuseReason::Amount)),
            "目标未保存：金额超过上限"
        );
        assert_eq!(
            zh(TargetOutcome::Refused(RefuseReason::Count)),
            "目标未保存：目标数量已达上限"
        );
        assert_eq!(
            zh(TargetOutcome::Refused(RefuseReason::Other(5014))),
            format!(
                "目标未保存：{} (5014 target_rejected)",
                describe_reject_code(5014, Lang::ZhCn)
            )
        );
        assert_eq!(
            zh(TargetOutcome::Unavailable(Some(6003))),
            "目标未保存：仓位服务暂不可用 (6003 downstream_unavailable)"
        );
        assert_eq!(
            zh(TargetOutcome::Unavailable(Some(6001))),
            "目标未保存：仓位服务暂不可用 (6001 rate_limited)"
        );
        assert_eq!(zh(TargetOutcome::Unavailable(None)), "目标未保存：仓位服务暂不可用");
        assert_eq!(zh(TargetOutcome::Unsupported), "服务器不支持目标");
        assert_eq!(
            zh(TargetOutcome::Failed(2206)),
            format!(
                "目标未保存：{} (2206 session_account_mismatch)",
                describe_reject_code(2206, Lang::ZhCn)
            )
        );
        assert_eq!(
            zh(TargetOutcome::Error(ClientError::Closed)),
            format!("目标未保存：{}", error_summary(Lang::ZhCn, &ClientError::Closed))
        );
        assert_eq!(
            outcome_text(&EN, Lang::En, &TargetOutcome::Refused(RefuseReason::Amount)),
            "Target not saved: Amount above the limit"
        );

        assert_eq!(blocked_text(z, Blocked::Pending), "正在保存…");
        assert_eq!(blocked_text(z, Blocked::NotServed), "服务器未提供目标功能");
        assert_eq!(
            blocked_text(z, Blocked::Amount(crate::model::input::FieldError::Required)),
            "目标金额：必填"
        );
        assert_eq!(blocked_text(z, Blocked::NoteTooLong), "备注：最多 64 字节");
        assert_eq!(blocked_text(z, Blocked::NoTarget), "没有可清除的目标");
        assert_eq!(blocked_text(&EN, Blocked::NoteTooLong), "Note: At most 64 bytes");
    }
}
