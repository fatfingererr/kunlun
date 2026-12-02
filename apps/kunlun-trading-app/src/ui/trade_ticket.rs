//! The open (`建仓`) and close (`平仓`) order windows of an A-share symbol ([`window`]), an
//! `egui::Window` opened with `建` and `平` on the positions and plan tabs
//! ([`crate::model::ticket`] holds its state and rules). The side follows the row's direction and
//! is in the title with the symbol as `名称 (代码)` (`建仓 贵州茅台 (600519) 买入`, the code alone
//! without the instrument master's name): `建仓` buys a long position and sells a short one (`增加空头持仓`; without a
//! position it takes the target's side, `建立空头持仓` for a sell), `平仓` sells a long position and
//! buys back a short one (`买回空头持仓`):
//!
//! ```text
//! ┌ 建仓 600519 买入 ───────────────────────────────────────────┐
//! │ 目标    买入 3,000,000.00  今日成交 1,362,600.00 (45.42%*)    │
//! │ 在途    买入 2 手 342,000.00  反向 卖出 —                     │
//! │ 差额    1,295,400.00 / 8 手（已扣在途）                       │
//! │ 价格    [ 1710.00 ] [用标价]  标价 1710.00 10:35              │
//! │ 金额    [ 684,000.00 ]                                        │
//! │ 数量    [ 4 ] 手                                              │
//! │ 百分比  [ 50 ] %*  [0%] [20%] [50%] [80%] [100%]              │
//! │ 委托金额 684,000.00  ＝ 差额 52.80%*  ＝ 账户 11.42%          │
//! │ [确定]  [取消]                                                │
//! └───────────────────────────────────────────────────────────────┘
//! ```
//!
//! The target line carries `(明日)` or `(MM-DD)` when the target day is not today; the close window
//! adds the sellable lots (T+1, less the working sells) and `无法确认 T+1` without the targets
//! answer, or for a short position the lots to buy back (`可买回`, less the working buys) and the
//! odd lot whole lots cannot buy back (`零股 50 股无法按手买回`). The field edited last drives the
//! order and keeps its text; the other two show the order that goes out. The percentage field and
//! its shortcuts are off without a base, which the window names (`未设置买入目标`, `未设置卖出目标`,
//! `尚未获取目标数据`, `已达成目标（含在途）`). Shares of the gap and of the equity above 100% are in
//! the warning colour. Under the line: `超过可用资金（可用 …，扣除未回报买单后 …）` for a buy above the
//! available cash; against the risk plan of today ([`crate::model::ticket::risk_warnings`])
//! `超过当日剩余额度（剩余 90,000.00）`, `超过库存上限（可买 4 手）`, `低于库存下限（可卖 13 手）` and
//! `可卖数量不足（可卖 8 手）`, with `风控试运行中，不会拒单` while the market's risk control runs in
//! shadow mode; `已按可卖数量调整` or `已按可买回数量调整` for a close cut to what it may take, and
//! outside the off-hours queue's direct interval `非交易时段：委托将进入中台收单，开盘前送出`
//! ([`queue_window_by_clock`]). None of these stop the order. Hovering the disabled `确定` says why
//! ([`blocked_text`]). `确定` sends the order and closes the window
//! ([`TradingApp::confirm_ticket`]).

use egui::{Button, Grid, Id, RichText, TextEdit, Ui};
use kunlun_client::{Describe, Lang, Market};

use super::positions::{last_text, nothing_to_close, working_text};
use super::{error, field_error, hint};
use crate::app::TradingApp;
use crate::i18n::Texts;
use crate::model::money::grouped;
use crate::model::positions::{shanghai_day, PositionRow};
use crate::model::targets::{signed_lots, target_marker};
use crate::model::ticket::{
    queue_window_by_clock, Blocked, CashWarning, CloseCap, Driver, InputError, PctOff, RiskWarning, ShortMove, Ticket,
    TicketKind, TicketView, SHORTCUTS,
};
use crate::model::timefmt::now_us;
use crate::model::working::opposite;
use crate::theme;

/// Width of the window.
const WIDTH: f32 = 470.0;

/// What a button of the window asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pick {
    Confirm,
    Cancel,
}

/// What one frame of the window reads besides the ticket itself.
struct Frame {
    t: &'static Texts,
    lang: Lang,
    /// The symbol's positions row (its mark)
    row: PositionRow,
    /// An order sent now goes to the off-hours queue
    queue: bool,
    /// Shanghai day (`YYYYMMDD`)
    today: u32,
    now_us: u64,
}

/// Draws the order window while one is open.
pub fn window(app: &mut TradingApp, ctx: &egui::Context) {
    let Some((kind, side, symbol)) = app
        .ticket
        .as_ref()
        .map(|tk| (tk.kind(), tk.side(), tk.symbol().to_string()))
    else {
        return;
    };
    let now = now_us();
    let (inputs, row) = app.ticket_inputs(&symbol, now);
    // The symbol's own market state, else the one the order form's subscription knows.
    let state = app
        .live
        .get(Market::CnA, &symbol)
        .map(|p| p.state)
        .filter(|s| *s != 0)
        .or(app.market.market_state());
    let frame = Frame {
        t: app.t(),
        lang: app.lang,
        row,
        queue: queue_window_by_clock(state, now),
        today: shanghai_day(now).unwrap_or_default(),
        now_us: now,
    };
    let Some(ticket) = app.ticket.as_mut() else {
        return;
    };
    ticket.update_inputs(inputs);
    let title = format!(
        "{} {} {}",
        kind_label(frame.t, kind),
        app.instruments.label(&symbol),
        side.describe(frame.lang)
    );
    let mut open = true;
    let mut pick = None;
    egui::Window::new(title)
        .id(Id::new("trade_ticket"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(WIDTH)
        .show(ctx, |ui| {
            pick = body(ui, &frame, ticket);
        });
    match pick {
        Some(Pick::Confirm) => app.confirm_ticket(),
        Some(Pick::Cancel) => app.ticket = None,
        None if !open => app.ticket = None,
        None => {}
    }
}

/// `建仓` or `平仓`.
fn kind_label(t: &Texts, kind: TicketKind) -> &'static str {
    match kind {
        TicketKind::Open => t.tkt_title_open,
        TicketKind::Close => t.tkt_title_close,
    }
}

/// One editable field of the window: its text, drawn with `width`; returns the new text when the
/// user changed it, and whether the field lost the focus.
fn field(ui: &mut Ui, enabled: bool, text: &str, width: f32) -> (Option<String>, bool) {
    let mut edited = text.to_string();
    let response = ui.add_enabled(enabled, TextEdit::singleline(&mut edited).desired_width(width));
    (response.changed().then_some(edited), response.lost_focus())
}

/// The window's header, fields, order line, messages and buttons; returns the button clicked.
fn body(ui: &mut Ui, f: &Frame, tk: &mut Ticket) -> Option<Pick> {
    let t = f.t;
    let kind = tk.kind();
    let v = tk.view().clone();
    Grid::new("trade_ticket_header")
        .num_columns(2)
        .spacing([8.0, 4.0])
        .show(ui, |ui| {
            for (label, text) in header_lines(t, f.lang, kind, &v, f.today) {
                ui.label(label);
                ui.label(RichText::new(text).monospace());
                ui.end_row();
            }
        });
    for note in short_notes(t, &v) {
        hint(ui, note);
    }
    if v.t1_unconfirmed {
        error(ui, t.tkt_t1_unconfirmed);
    }
    ui.separator();
    Grid::new("trade_ticket_fields")
        .num_columns(2)
        .spacing([8.0, 6.0])
        .show(ui, |ui| {
            ui.label(t.order_price);
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    let (edited, left) = field(ui, true, &v.price_text, 110.0);
                    if let Some(text) = edited {
                        tk.set_price_text(text);
                    }
                    if left {
                        tk.tidy_price();
                    }
                    if ui
                        .add_enabled(v.latest.is_some(), Button::new(t.tkt_use_latest))
                        .on_hover_text(t.market_fill_hint)
                        .clicked()
                    {
                        tk.use_latest();
                    }
                    let mut latest =
                        RichText::new(format!("{} {}", t.pos_col_last, last_text(t, &f.row, f.now_us))).small();
                    if f.row.live.stale {
                        latest = latest.color(theme::HINT);
                    }
                    ui.label(latest);
                });
                if let Some(e) = v.price_error.filter(|_| !v.price_text.trim().is_empty()) {
                    error(ui, field_error(t, e));
                }
            });
            ui.end_row();

            ui.label(t.tkt_amount);
            ui.vertical(|ui| {
                if let (Some(text), _) = field(ui, true, &v.amount_text, 160.0) {
                    tk.set_amount_text(text);
                }
                driver_error(ui, t, &v, Driver::Amount);
            });
            ui.end_row();

            ui.label(t.order_qty);
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    if let (Some(text), _) = field(ui, true, &v.qty_text, 80.0) {
                        tk.set_qty_text(text);
                    }
                    ui.label(t.pos_lots);
                });
                driver_error(ui, t, &v, Driver::Qty);
            });
            ui.end_row();

            ui.label(t.tkt_pct);
            ui.vertical(|ui| {
                let on = v.pct_enabled();
                ui.horizontal(|ui| {
                    if let (Some(text), _) = field(ui, on, &v.pct_text, 60.0) {
                        tk.set_pct_text(text);
                    }
                    ui.label(if v.base_marked { "%*" } else { "%" });
                    for pct in SHORTCUTS {
                        if ui.add_enabled(on, Button::new(format!("{pct}%")).small()).clicked() {
                            tk.shortcut(pct);
                        }
                    }
                });
                if let Some(off) = v.pct_off {
                    hint(ui, pct_off_text(t, off));
                }
                driver_error(ui, t, &v, Driver::Pct);
            });
            ui.end_row();
        });
    ui.separator();
    let [amount, gap, equity] = order_line(t, &v);
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(amount).strong());
        ui.label(warn_if(gap, v.over_gap()));
        ui.label(warn_if(equity, v.over_equity()));
    });
    if let Some(w) = &v.cash {
        error(ui, cash_text(t, w));
    }
    for w in &v.risk {
        error(ui, risk_text(t, *w));
    }
    if v.risk_shadow && !v.risk.is_empty() {
        hint(ui, t.tkt_risk_shadow);
    }
    if v.clamped {
        hint(
            ui,
            if v.short == Some(ShortMove::Cover) {
                t.tkt_clamped_cover
            } else {
                t.tkt_clamped
            },
        );
    }
    if f.queue {
        ui.label(RichText::new(t.tkt_queue_hint).color(theme::PENDING));
    }
    ui.add_space(4.0);
    let mut pick = None;
    ui.horizontal(|ui| {
        let confirm = ui.add_enabled(v.confirm.is_ok(), Button::new(RichText::new(t.tkt_confirm).strong()));
        if confirm.clicked() {
            pick = Some(Pick::Confirm);
        }
        if let Err(b) = v.confirm {
            confirm.on_disabled_hover_text(blocked_text(t, &v, b));
        }
        if ui.button(t.tgt_cancel).clicked() {
            pick = Some(Pick::Cancel);
        }
    });
    pick
}

/// `text`, in the warning colour when `over`.
fn warn_if(text: String, over: bool) -> RichText {
    let text = RichText::new(text).monospace();
    if over {
        text.color(theme::WARN)
    } else {
        text
    }
}

/// The error of the `driver` field, under it, while it drives the order.
fn driver_error(ui: &mut Ui, t: &Texts, v: &TicketView, driver: Driver) {
    if let Some(e) = v.input_error.filter(|_| v.driver == driver) {
        error(ui, input_error_text(t, e));
    }
}

/// What the order does to a short position, under the header: `增加空头持仓`, `建立空头持仓` or
/// `买回空头持仓`, and for a buy back the odd lot whole lots cannot buy back.
pub(crate) fn short_notes(t: &Texts, v: &TicketView) -> Vec<String> {
    let mut out = Vec::new();
    match v.short {
        Some(ShortMove::Add) => out.push(t.tkt_add_short_hint.to_string()),
        Some(ShortMove::Open) => out.push(t.tkt_open_short_hint.to_string()),
        Some(ShortMove::Cover) => {
            out.push(t.tkt_cover_hint.to_string());
            if v.odd_lot > 0 {
                out.push(t.tkt_cover_odd_lot.replace("{n}", &v.odd_lot.to_string()));
            }
        }
        None => {}
    }
    out
}

/// The header's lines: the target with the day's trades and progress, the working orders of both
/// sides, the gap after the working orders (with a target), the lots the close window may take
/// (sellable, or to buy back).
pub(crate) fn header_lines(
    t: &Texts,
    lang: Lang,
    kind: TicketKind,
    v: &TicketView,
    today: u32,
) -> Vec<(&'static str, String)> {
    let none = || t.none.to_string();
    let target = v.target.map_or_else(none, |fig| {
        let marker = v
            .target_day
            .and_then(|d| target_marker(d, today))
            .map_or_else(String::new, |m| format!(" {}", m.label(t.pos_tomorrow)));
        format!(
            "{} {}{marker}  {} {} ({})",
            fig.side.describe(lang),
            grouped(fig.amount),
            t.tgt_traded,
            grouped(fig.traded),
            v.progress_text()
        )
    });
    let working = format!(
        "{}  {} {}",
        working_text(t, lang, v.side, &v.same),
        t.tkt_opposite,
        working_text(t, lang, opposite(v.side), &v.opposite)
    );
    let mut out = vec![(t.tgt_title, target), (t.pos_working, working)];
    if let Some(fig) = v.target {
        let lots = fig
            .qty_gap
            .map_or_else(none, |s| format!("{} {}", signed_lots(s), t.pos_lots));
        out.push((
            t.tgt_gap,
            format!("{} / {lots}{}", grouped(fig.gap), t.tgt_after_working),
        ));
    }
    if kind == TicketKind::Close {
        let cap = i64::try_from(v.cap.unwrap_or(0)).unwrap_or(i64::MAX);
        let label = if v.short == Some(ShortMove::Cover) {
            t.pos_coverable
        } else {
            t.pos_sellable
        };
        out.push((label, format!("{} {}", signed_lots(cap), t.pos_lots)));
    }
    out
}

/// The order line in three parts: `委托金额 684,000.00`, `＝ 差额 52.80%*`, `＝ 账户 11.42%`.
pub(crate) fn order_line(t: &Texts, v: &TicketView) -> [String; 3] {
    [
        format!("{} {}", t.tkt_order_amount, v.order_amount_text()),
        format!("{} {} {}", t.tkt_equals, t.tgt_gap, v.of_gap_text()),
        format!("{} {} {}", t.tkt_equals, t.tkt_of_equity, v.of_equity_text()),
    ]
}

/// `超过可用资金（可用 1,000,000.00）`, with the cash left after the unreported buy orders when they
/// lowered it.
pub(crate) fn cash_text(t: &Texts, w: &CashWarning) -> String {
    let text = if w.reduced() {
        t.tkt_over_cash_reduced
    } else {
        t.tkt_over_cash
    };
    text.replace("{avail}", &grouped(w.avail))
        .replace("{safe}", &grouped(w.avail_safe))
}

/// An order beyond the risk plan, in words: `超过当日剩余额度（剩余 90,000.00）`,
/// `超过库存上限（可买 4 手）`, `低于库存下限（可卖 13 手）`, `可卖数量不足（可卖 8 手）`.
pub(crate) fn risk_text(t: &Texts, w: RiskWarning) -> String {
    let lots = |shares: i64| format!("{} {}", signed_lots(shares), t.pos_lots);
    match w {
        RiskWarning::DayLimit { remaining } => t.tkt_risk_day_limit.replace("{amount}", &grouped(remaining)),
        RiskWarning::AboveUpper { buyable } => t.tkt_risk_above_upper.replace("{n}", &lots(buyable)),
        RiskWarning::BelowLower { by_level } => t.tkt_risk_below_lower.replace("{n}", &lots(by_level)),
        RiskWarning::NotSellable { sellable } => t.tkt_risk_not_sellable.replace("{n}", &lots(sellable)),
    }
}

/// Why the percentage is off, in words.
pub(crate) fn pct_off_text(t: &Texts, off: PctOff) -> &'static str {
    match off {
        PctOff::NoBuyTarget => t.tkt_no_buy_target,
        PctOff::NoSellTarget => t.tkt_no_sell_target,
        PctOff::NoTargets => t.tkt_no_targets,
        PctOff::TargetReached => t.tkt_target_reached,
    }
}

/// Why the driving field cannot be used, in words.
fn input_error_text(t: &Texts, e: InputError) -> &'static str {
    match e {
        InputError::Field(f) => field_error(t, f),
        InputError::Percent => t.tkt_err_pct,
    }
}

/// Label of the `driver` field.
fn driver_label(t: &Texts, driver: Driver) -> &'static str {
    match driver {
        Driver::Amount => t.tkt_amount,
        Driver::Qty => t.order_qty,
        Driver::Pct | Driver::None => t.tkt_pct,
    }
}

/// Why `确定` is off, in words.
pub(crate) fn blocked_text(t: &Texts, v: &TicketView, b: Blocked) -> String {
    match b {
        Blocked::NothingToSell => t.pos_nothing_to_sell.to_string(),
        Blocked::NothingToCover => nothing_to_close(
            t,
            Some(CloseCap {
                side: v.side,
                shares: 0,
                odd_lot: v.odd_lot,
                bought_today: false,
            }),
        )
        .to_string(),
        Blocked::Price(e) => format!("{}{}{}", t.order_price, t.colon, field_error(t, e)),
        Blocked::Empty => t.tkt_empty.to_string(),
        Blocked::Input(e) => format!("{}{}{}", driver_label(t, v.driver), t.colon, input_error_text(t, e)),
        Blocked::NoBase => pct_off_text(t, v.pct_off.unwrap_or(PctOff::NoBuyTarget)).to_string(),
        Blocked::Zero => t.tkt_zero.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use kunlun_client::{Amount, CashSnapshot, Ccy, Price, Side, TargetSnapshot, TargetSource};

    use super::*;
    use crate::i18n::{EN, ZH_CN};
    use crate::model::input::FieldError;
    use crate::model::ticket::TicketInputs;
    use crate::model::working::Working;

    const DAY: u32 = 20_261_109;

    fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    fn target(side: Option<Side>, amount: &str, day: u32) -> TargetSnapshot {
        TargetSnapshot {
            market: Market::CnA,
            symbol: "600519".into(),
            ccy: Ccy::CNY,
            trading_day: day,
            side,
            amount: amt(amount),
            rev: 2,
            set_us: 0,
            set_session_id: 0,
            source: TargetSource::Client,
            prev_side: None,
            prev_amount: Amount::ZERO,
            legs_day: day,
            day_buy_qty: 1_000,
            day_buy_amt: amt("1705000"),
            day_sell_qty: 200,
            day_sell_amt: amt("342400"),
            note: String::new(),
        }
    }

    /// Example 7b: a buy target of 3,000,000.00, 2 lots working at 1,710.00, equity 5,988,000.00,
    /// 1,000,000.00 recallable less 342,000.00 unreported.
    fn inputs() -> TicketInputs {
        TicketInputs {
            latest: Some(px("1710.00")),
            plan: Some(px("1710.00")),
            buy: Working {
                shares: 200,
                amount: amt("342000"),
                estimated: false,
            },
            sell: Working::default(),
            targets_known: true,
            target: Some(target(Some(Side::Buy), "3000000", DAY)),
            qty: 2_800,
            q_open: 2_000,
            equity: Some(amt("5988000")),
            cash: Some(CashSnapshot {
                ccy: Ccy::CNY,
                transfers: amt("1200000"),
                flows: Amount::ZERO,
                cash: amt("1200000"),
                orders: Amount::ZERO,
                margin: Amount::ZERO,
                recallable: amt("1000000"),
            }),
            unreported_buys: amt("342000"),
            risk: None,
        }
    }

    #[test]
    fn the_open_window_follows_example_7b() {
        let mut tk = Ticket::open(TicketKind::Open, "600519", inputs());
        let z = &ZH_CN;
        assert_eq!(
            header_lines(z, Lang::ZhCn, TicketKind::Open, tk.view(), DAY),
            [
                ("目标", "买入 3,000,000.00  今日成交 1,362,600.00 (45.42%*)".to_string()),
                ("在途", "买入 2 手 342,000.00  反向 卖出 —".to_string()),
                ("差额", "1,295,400.00 / 8 手（已扣在途）".to_string()),
            ]
        );
        assert_eq!(
            blocked_text(z, tk.view(), tk.view().confirm.unwrap_err()),
            "请输入金额、数量或百分比"
        );
        tk.shortcut(50);
        assert_eq!(
            order_line(z, tk.view()),
            ["委托金额 684,000.00", "＝ 差额 52.80%*", "＝ 账户 11.42%"]
        );
        assert_eq!(
            cash_text(z, &tk.view().cash.unwrap()),
            "超过可用资金（可用 1,000,000.00，扣除未回报买单后 658,000.00）"
        );
        assert_eq!(
            order_line(&EN, tk.view()),
            ["Order amount 684,000.00", "= Gap 52.80%*", "= Equity 11.42%"]
        );
        // Nothing unreported: only the cash named.
        let w = CashWarning {
            avail: amt("1000000"),
            avail_safe: amt("1000000"),
        };
        assert_eq!(cash_text(z, &w), "超过可用资金（可用 1,000,000.00）");
        assert_eq!(cash_text(&EN, &w), "Above the available cash (available 1,000,000.00)");
        // Tomorrow's target is marked so.
        let tk = Ticket::open(
            TicketKind::Open,
            "600519",
            TicketInputs {
                target: Some(target(Some(Side::Buy), "3000000", DAY + 1)),
                ..inputs()
            },
        );
        assert_eq!(
            header_lines(&EN, Lang::En, TicketKind::Open, tk.view(), DAY)[0].1,
            "Buy 3,000,000.00 (tomorrow)  Traded today 1,362,600.00 (45.42%*)"
        );
    }

    #[test]
    fn the_close_window_names_the_sellable_lots() {
        // No target: the header has no gap; of 2,000 shares held at the open 200 were sold today.
        let tk = Ticket::open(
            TicketKind::Close,
            "600519",
            TicketInputs {
                target: Some(target(None, "0", DAY)),
                buy: Working::default(),
                ..inputs()
            },
        );
        assert_eq!(
            header_lines(&ZH_CN, Lang::ZhCn, TicketKind::Close, tk.view(), DAY),
            [
                ("目标", "—".to_string()),
                ("在途", "卖出 —  反向 买入 —".to_string()),
                ("可卖", "18 手".to_string())
            ]
        );
        assert!(!tk.view().t1_unconfirmed);
        // Without the targets answer the sellable lots are not confirmed.
        let tk = Ticket::open(
            TicketKind::Close,
            "600519",
            TicketInputs {
                targets_known: false,
                ..inputs()
            },
        );
        assert!(tk.view().t1_unconfirmed);
        assert_eq!(
            header_lines(&ZH_CN, Lang::ZhCn, TicketKind::Close, tk.view(), DAY)[2],
            ("可卖", "28 手".to_string())
        );
        // Nothing to sell.
        let tk = Ticket::open(
            TicketKind::Close,
            "600519",
            TicketInputs {
                sell: Working {
                    shares: 1_800,
                    amount: amt("3078000"),
                    estimated: false,
                },
                ..inputs()
            },
        );
        assert_eq!(
            blocked_text(&ZH_CN, tk.view(), tk.view().confirm.unwrap_err()),
            "无可卖持仓"
        );
        assert!(
            short_notes(&ZH_CN, tk.view()).is_empty(),
            "a long position's windows say nothing of a short"
        );
    }

    /// 350 shares short, no target, nothing working, cash to spare.
    fn short_350() -> TicketInputs {
        TicketInputs {
            buy: Working::default(),
            target: Some(target(None, "0", DAY)),
            qty: -350,
            q_open: -350,
            unreported_buys: Amount::ZERO,
            ..inputs()
        }
    }

    #[test]
    fn the_close_window_of_a_short_position_names_the_lots_to_buy_back() {
        let z = &ZH_CN;
        let mut tk = Ticket::open(TicketKind::Close, "600519", short_350());
        assert_eq!(tk.side(), Side::Buy);
        assert_eq!(
            header_lines(z, Lang::ZhCn, TicketKind::Close, tk.view(), DAY),
            [
                ("目标", "—".to_string()),
                ("在途", "买入 —  反向 卖出 —".to_string()),
                ("可买回", "3 手".to_string()),
            ]
        );
        assert_eq!(short_notes(z, tk.view()), ["买回空头持仓", "零股 50 股无法按手买回"]);
        assert_eq!(
            short_notes(&EN, tk.view()),
            [
                "Buys back the short position",
                "The odd lot of 50 shares cannot be bought back in lots"
            ]
        );
        assert!(!tk.view().t1_unconfirmed);
        tk.set_qty_text("5");
        assert_eq!((tk.view().shares, tk.view().clamped), (Some(300), true));
        assert_eq!(
            (z.tkt_clamped_cover, order_line(z, tk.view())[0].as_str()),
            ("已按可买回数量调整", "委托金额 513,000.00")
        );
        // The working buys cover all but the odd lot, or all of it: 确定 says why it is off.
        let mut covered = Ticket::open(
            TicketKind::Close,
            "600519",
            TicketInputs {
                buy: Working {
                    shares: 300,
                    amount: amt("513000"),
                    estimated: false,
                },
                ..short_350()
            },
        );
        covered.set_qty_text("1");
        assert_eq!(
            blocked_text(z, covered.view(), covered.view().confirm.unwrap_err()),
            "剩余空头不足一手，无法按手买回"
        );
        let exact = TicketInputs {
            qty: -300,
            q_open: -300,
            buy: Working {
                shares: 300,
                amount: amt("513000"),
                estimated: false,
            },
            ..short_350()
        };
        let tk = Ticket::open(TicketKind::Close, "600519", exact);
        assert_eq!(
            blocked_text(z, tk.view(), tk.view().confirm.unwrap_err()),
            "在途买单已覆盖空头持仓"
        );
        assert_eq!(short_notes(z, tk.view()), ["买回空头持仓"], "no odd lot");
    }

    #[test]
    fn the_open_window_of_a_short_position_sells_and_says_so() {
        let z = &ZH_CN;
        let mut tk = Ticket::open(TicketKind::Open, "600519", short_350());
        assert_eq!(tk.side(), Side::Sell);
        assert_eq!(
            header_lines(z, Lang::ZhCn, TicketKind::Open, tk.view(), DAY),
            [("目标", "—".to_string()), ("在途", "卖出 —  反向 买入 —".to_string())]
        );
        assert_eq!(short_notes(z, tk.view()), ["增加空头持仓"]);
        assert_eq!(
            (
                tk.view().pct_off,
                pct_off_text(z, PctOff::NoSellTarget),
                pct_off_text(&EN, PctOff::NoSellTarget)
            ),
            (Some(PctOff::NoSellTarget), "未设置卖出目标", "No sell target")
        );
        tk.shortcut(50);
        assert_eq!(
            blocked_text(z, tk.view(), tk.view().confirm.unwrap_err()),
            "未设置卖出目标"
        );
        tk.set_qty_text("2");
        assert_eq!((tk.view().confirm, tk.view().cash), (Ok(()), None));
        // A flat row with a sell target opens a short position.
        let flat = TicketInputs {
            target: Some(target(Some(Side::Sell), "500000", DAY)),
            qty: 0,
            q_open: 0,
            ..short_350()
        };
        let tk = Ticket::open(TicketKind::Open, "600519", flat);
        assert_eq!(
            (tk.side(), short_notes(z, tk.view())),
            (Side::Sell, vec!["建立空头持仓".to_string()])
        );
    }

    #[test]
    fn orders_beyond_the_risk_plan_are_worded() {
        let z = &ZH_CN;
        assert_eq!(
            risk_text(
                z,
                RiskWarning::DayLimit {
                    remaining: amt("90000")
                }
            ),
            "超过当日剩余额度（剩余 90,000.00）"
        );
        assert_eq!(
            risk_text(
                z,
                RiskWarning::DayLimit {
                    remaining: amt("-27850")
                }
            ),
            "超过当日剩余额度（剩余 -27,850.00）"
        );
        assert_eq!(
            risk_text(z, RiskWarning::AboveUpper { buyable: 400 }),
            "超过库存上限（可买 4 手）"
        );
        assert_eq!(
            risk_text(z, RiskWarning::BelowLower { by_level: 1_350 }),
            "低于库存下限（可卖 13.5 手）"
        );
        assert_eq!(
            risk_text(z, RiskWarning::NotSellable { sellable: 800 }),
            "可卖数量不足（可卖 8 手）"
        );
        assert_eq!(
            risk_text(&EN, RiskWarning::AboveUpper { buyable: 0 }),
            "Above the upper inventory level (can buy 0 lots)"
        );
        assert_eq!(
            (z.tkt_risk_shadow, EN.tkt_risk_shadow),
            (
                "风控试运行中，不会拒单",
                "Risk control runs as a trial: nothing is refused"
            )
        );
        // In the window: under the order line, after the cash warning.
        let risk = crate::model::risk::ticket_risk(
            &crate::model::risk::tests::plan(crate::model::risk::tests::DAY, true),
            Market::CnA,
            "600519",
        );
        let mut tk = Ticket::open(TicketKind::Open, "600519", TicketInputs { risk, ..inputs() });
        tk.shortcut(50);
        let v = tk.view();
        assert_eq!(
            v.risk.iter().map(|w| risk_text(z, *w)).collect::<Vec<_>>(),
            ["超过当日剩余额度（剩余 90,000.00）"]
        );
        assert!(v.cash.is_some() && v.confirm.is_ok() && !v.risk_shadow);
    }

    #[test]
    fn every_reason_is_worded() {
        let z = &ZH_CN;
        assert_eq!(pct_off_text(z, PctOff::NoBuyTarget), "未设置买入目标");
        assert_eq!(pct_off_text(z, PctOff::NoSellTarget), "未设置卖出目标");
        assert_eq!(pct_off_text(z, PctOff::NoTargets), "尚未获取目标数据");
        assert_eq!(pct_off_text(z, PctOff::TargetReached), "已达成目标（含在途）");
        assert_eq!(pct_off_text(&EN, PctOff::NoTargets), "No targets answer yet");
        let mut tk = Ticket::open(TicketKind::Open, "600519", inputs());
        let reason = |tk: &Ticket| blocked_text(z, tk.view(), tk.view().confirm.unwrap_err());
        tk.set_pct_text("1000");
        assert_eq!(reason(&tk), "百分比：须为 0 到 999.99，最多两位小数");
        tk.set_amount_text("0");
        assert_eq!(reason(&tk), "金额：须大于 0");
        tk.set_qty_text("1.5");
        assert_eq!(reason(&tk), "数量：须为大于 0 的整数");
        tk.shortcut(0);
        assert_eq!(reason(&tk), "委托数量为 0");
        tk.set_price_text("");
        assert_eq!(reason(&tk), "价格：必填");
        assert_eq!(
            blocked_text(z, tk.view(), Blocked::Price(FieldError::Price)),
            "价格：不是有效的十进制数"
        );
        // A percentage without a base names why there is none.
        let mut tk = Ticket::open(
            TicketKind::Open,
            "600519",
            TicketInputs {
                targets_known: false,
                ..inputs()
            },
        );
        tk.shortcut(50);
        assert_eq!(reason(&tk), "尚未获取目标数据");
        let mut tk = Ticket::open(
            TicketKind::Open,
            "600519",
            TicketInputs {
                target: Some(target(Some(Side::Sell), "500000", DAY)),
                ..inputs()
            },
        );
        tk.shortcut(50);
        assert_eq!(reason(&tk), "未设置买入目标");
        assert_eq!(
            input_error_text(&EN, InputError::Percent),
            "Must be from 0 to 999.99 with at most two decimals"
        );
        assert_eq!(
            (kind_label(z, TicketKind::Open), kind_label(z, TicketKind::Close)),
            ("建仓", "平仓")
        );
    }
}
