//! Positions tab: the account's positions with live PnL from the latest 5-minute bar and the
//! account's CNY figures ([`crate::model::positions`]), and the parts of a row the plan tab
//! ([`super::plan`]) draws the same way.
//!
//! At the top of the tab `设置` picks the summary's figures and the table's columns it shows
//! ([`super::columns`]): a hidden one leaves its header and its cells out, and with no figure of
//! the summary left the summary is not drawn. The instrument always shows. `导出` right of it copies
//! or saves the summary and the table as they are shown, without the actions ([`export_sheet`],
//! [`super::export`]).
//!
//! The tab asks for nothing itself: positions, targets, cash and the account's PnL come on the
//! schedule of [`crate::model::positions::RefreshSchedule`]. Above the table it names why the last
//! answer brought no data (`服务器未提供仓位服务`, `仓位服务暂不可用 (6003 downstream_unavailable)`,
//! `持仓查询超时`; the plan tab names it too) and shows a small table of the account's CNY figures,
//! each label centred above its right-aligned value ([`account_summary`], [`summary_cells`]):
//!
//! ```text
//!     资金          总市值     持仓占比      总资产     至昨未实现  至昨已实现  基准损益   今日未实现  今日已实现  费税   交易损益   今日盈亏    至今盈亏     %     最大回撤  恢复因子
//! 1,200,000.00  4,788,000.00   79.96%   5,988,000.00   62,600.00       0.00   20,000.00   4,000.00   1,400.00   0.00   5,400.00   25,400.00   88,000.00   7.33%    0.58%     12.57
//! ```
//!
//! `—` stands for the funds and the equity without a cash answer; an equity below zero is shown as
//! it is. `持仓占比` is the market value over the equity, the last `%` the PnL to date over the
//! funds put in (`初始资金`: the net of the allocations and recalls, the cash answer's `transfers`),
//! each in percent with two decimals rounded half away from zero and its figures on hover
//! (`4,788,000.00 ÷ 5,988,000.00 = 79.96%`); `—` without a cash answer or a divisor above zero. The
//! PnL figures and the last `%` are red above zero, green below. They add up every CNY position, those
//! closed today included ([`crate::model::day_pnl`]): today unrealized, today realized and the fees
//! and taxes add up to trading, the baseline and trading to the PnL of the day, and the realized and
//! unrealized PnL to yesterday and the PnL of the day to the figure to date. A sum that leaves out positions whose figure is not known has `*` after it and
//! says so on hover (`部分代码尚未获取当日成交数据`). Hovering a label shows the formula of its figure
//! (`初始资金 + 已实现损益 – 持仓成本`, `(数量 × 标价) 总和`, `资金 + 总市值`, …), as the column
//! headers do.
//!
//! `最大回撤` and `恢复因子` are the account's, of its A-share CNY positions measured from its start
//! day on ([`crate::model::drawdown`], [`drawdown_cells`]): the largest fall of the PnL to date from
//! its high, now included, over the funds put in like the last `%` (`0.58%`, the default colour),
//! and the PnL since the start day (`区间盈亏`) over that fall (`12.57`, red above zero, green
//! below, `0.00` without a fall). Their hovers have the figures, one per line:
//!
//! ```text
//! 最大回撤  高点 95,000.00 · 当前 88,000.00 · 回撤 7,000.00 ÷ 1,200,000.00 = 0.58%
//!           起算日 2026-10-20 · 已计入最大回撤 1,000.00
//!           分母为初始资金
//! 恢复因子  区间盈亏 88,000.00 ÷ 最大回撤 7,000.00 = 12.57
//!           区间盈亏 = 至今盈亏 – 起算日 2026-10-20 的至今盈亏
//! ```
//!
//! Both show `—` until the account's first close (`下次收盘后开始计算` on hover) and while the
//! server sends no drawdowns; without the funds put in, or with none above zero, the max drawdown
//! shows `—` and the recovery factor is taken from the amounts. A fall that rounds to `0.00%` shows a
//! recovery factor of `0.00` and says so on hover (`最大回撤 3.03 不足 0.01%，恢复因子记为 0.00`).
//!
//! One row per position with a quantity (market, symbol, trade class), then the positions closed
//! today whose today unrealized or realized is not zero, or not known yet, or whose round ended
//! today ([`crate::model::positions::held_rows`]), until the position service starts the next day.
//! Every header is centred and every number right-aligned ([`super::header_row`],
//! [`super::right_aligned`]); hovering a header of a figure shows its formula ([`header_tips`]). The
//! PnL columns are those of [`crate::model::day_pnl`], in its symbols; their cells are red above
//! zero, green below, and their hover is the header's formula with the row's numbers in it, on one
//! line, terms worth zero left out ([`day_cells`]):
//!
//! | Column | Shows | Hover | Header's hover |
//! |---|---|---|---|
//! | actions | `计`, `建`, `平`, small, text fixed | what they do, or why they are off | |
//! | instrument (`商品`) | `名称 (代码)` with the instrument master's name (the code alone without one), `融资`/`融券` after it for a margin class (`贵州茅台 (600519) 融资`); a click fills the code into the new order form | market, currency, trade class | |
//! | quantity | signed lots for A-shares, units otherwise; `0` for a position closed today | shares, quantity at the open, sellable (T+1) or, for a short position, to buy back (A-share cash rows), working orders of both sides | |
//! | weight | `42%`, `-3%`: the absolute value over that of the listed rows of the currency, signed like the value; `0%` for a position closed today; empty when the listed rows add up to zero | | `|市值| ÷ 各持仓 |市值| 总和` |
//! | value | live market value | the server's | `数量 × 标价` |
//! | established cost (`建仓成本`) | the FIFO cost of the position left, fees and taxes included, per share (`avg_cost`), two decimals for A-shares; `0.00` without a position | average price without charges, and the start day of the round (`起算日 2026-10-30`; `上线前持仓` for a position held before tracking started) | `FIFO 剩余持仓成本（含费税）÷ 数量` |
//! | liquidation cost (`平仓成本`) | the round's closes per share closed, net of their fees and taxes for a long position (with them added for a short one), two decimals for A-shares; `0.00` while the round closed nothing or without a round; on a flat row the round that ended today, grey | `平仓 2 手 · 成交均价（不含费税） 1712.00 · 起算日 2026-10-30`, with `今日结束的上一轮 13.80` after it once a round ended today; `今日结束的一轮 · 平仓 25 手` on a flat row | `本轮平仓成交（扣费税）÷ 平仓数量，持仓归零后重新起算` |
//! | mark (`标价`) | the price only; grey when stale | its time in the display time zone, `2026/11/10 10:35`: the bar's end, or the server's mark time | `最新 5 分钟 K 线收盘价；没有时为服务器标价` |
//! | spread (`%`) | `(mark − established cost) ÷ established cost`, each as shown (cents for A-shares), in percent with two decimals (`1.87%`); red when it favours the position (above zero long, below zero short), green against it, default for a flat one | `(1710.00 – 1678.57) ÷ 1678.57 = 1.87%` | `(标价 – 建仓成本) ÷ 建仓成本` |
//! | to yesterday (`至昨未实现`) | `U + R − DN`, the same all day | `2000 × (1700.00 – 1668.70) = 62,600.00` | `日初持仓 × (昨收 – 日初成本)` |
//! | realized to yesterday (`至昨已实现`) | the server's realized PnL since the position was opened less that of the day | | `开仓以来已实现损益 (含费税)，不含今日` |
//! | baseline (`基准损益`) | `Q0 × (C − P)` | `2000 × (1710.00 – 1700.00) = 20,000.00` | `日初持仓 × (标价 – 昨收)` |
//! | today unrealized (`今日未实现`) | the day's unmatched fills against the mark | `800 × (1710.00 – 1705.00) = 4,000.00`; `-600 × (28.74 – 28.62) = -72.00` for shares sold | `当日未配对数量 × (标价 – 未配对成交均价)` |
//! | today realized (`今日已实现`) | the day's round trips | `200 × (1712.00 – 1705.00) = 1,400.00` | `当日回转数量 × (回转卖出均价 – 回转买入均价)` |
//! | fees and taxes (`费税`) | the day's fee and tax, negative | `– 51.15 – 342.40 = -393.55` | `– 今日手续费 – 今日税` |
//! | trading (`交易损益`) | today unrealized + today realized + fees and taxes | `4,000.00 + 1,400.00 + (-393.55) = 5,006.45` | `今日未实现 + 今日已实现 + 费税` |
//! | today (`今日盈亏`) | baseline + trading | `20,000.00 + 5,006.45 = 25,006.45` | `基准损益 + 交易损益` |
//! | to date (`至今盈亏`) | realized and unrealized to yesterday + today | `62,993.55 + 25,006.45 = 88,000.00` | `至昨已实现 + 至昨未实现 + 今日盈亏` |
//! | to date over deposits (`%`) | the P&L to date over the funds put in (`初始资金`), like the summary's `%` and the max drawdown, two decimals (`7.33%`), coloured like it; `—` without funds put in above zero or for a row in another currency | `88,000.00 ÷ 1,200,000.00 = 7.33%` | `至今盈亏 ÷ 初始资金` |
//! | max drawdown (`最大回撤`) | the largest fall of the round's P&L from its high, now included, over the funds put in (`初始资金`, as the `%` before it), two decimals (`0.65%`), the default colour; `0.00%` for a position closed today; `—` without funds put in above zero or for a row in another currency | `高点 5,459.10 · 当前 -1,040.90 · 回撤 6,500.00 ÷ 1,000,000.00 = 0.65%`, `起算日 2026-11-19 · 已计入最大回撤 6,000.00`, `分母为初始资金` on three lines | `本轮盈亏自高点的最大回落 ÷ 初始资金；持仓归零后重新起算` |
//! | recovery factor (`恢复因子`) | the round's P&L over its max drawdown amount, two decimals (`-0.16`), red above zero, green below; `0.00` without a drawdown, for a drawdown below 0.01% of the funds put in and for a position closed today; from the amounts without funds put in | `本轮盈亏 -1,040.90 ÷ 最大回撤 6,500.00 = -0.16`; `最大回撤 3.03 不足 0.01%，恢复因子记为 0.00` below 0.01% | `本轮盈亏 ÷ 最大回撤金额；最大回撤为 0 时为 0.00` |
//!
//! In a hover an amount after an operator is in parentheses when it is negative
//! (`200.00 + (-50.00) = 150.00`); a sum left with one added amount, which is the figure itself, has
//! no hover. While the matched fills of the day of a traded position are not known (a server that
//! predates them), its today unrealized and realized are empty and say so on hover
//! (`尚未获取当日成交数据`), and the trading hover takes their known sum as one amount
//! (`5,400.00 + (-393.55) = 5,006.45`); a position held at the open without a previous
//! close shows `—` as its baseline and its PnL of the day.
//!
//! A round is the position since it last left zero; the liquidation cost and the start day are
//! those of the row's round ([`crate::model::positions::PositionRow::round`]), and the round
//! starts again once the position is back to zero. A position closed today stays listed until the
//! position service starts the next day while its round that ended shows. A server that sends no
//! rounds leaves the liquidation cost empty and the start day out of the hover.
//!
//! The max drawdown and the recovery factor are those of the row's round as well, read at the
//! row's mark ([`crate::model::drawdown`]). The server measures the round at every close, before
//! it at the day's low for a long position and at the day's high for a short one (both with the
//! quantity of the close), and at the round's end; the max drawdown it sends, `已计入最大回撤` on
//! hover, also takes today's low or high so far, and the account's the sum of its positions at
//! those prices. A price that climbs back lowers the max drawdown to that one, a partial close
//! leaves it as it is, and a round opened today starts at `0.00%` and `0.00` (its opening fees, a
//! fall below 0.01%, are said on hover) unless today's low so far is below its buying price (its
//! high above the selling price of a short one): the day's low or high counts also when it came
//! before the opening fill. A round that ended today adds
//! `今日结束的一轮 · 最大回撤 0.60% · 恢复因子 0.24` as the last line of both hovers, the only one of
//! a position closed today. A position held since before the server measured drawdowns shows `—`
//! in both (`下次收盘后开始计算` on hover) until its next close; a server that sends no drawdowns
//! leaves both `—` without hover. Neither cell turns grey with a stale mark.
//!
//! The action buttons are the same on both tabs ([`buttons`]): they open the target dialog (`计`,
//! [`super::target_dialog`]) and the order windows (`建`, `平`, [`super::trade_ticket`]) of the
//! row's symbol; one dialog and one order window may be open at a time. The order windows follow
//! the row's direction ([`crate::model::ticket::TicketKind::side_for`]):
//!
//! | Row | `建` | `平` |
//! |---|---|---|
//! | long | buys | sells the T+1 sellable shares |
//! | short | sells, adding to the short | buys it back in whole lots ([`crate::model::ticket::close_cap`]) |
//! | flat (plan tab only) | the side of the symbol's target, else buys | off: nothing to sell |
//!
//! Hovering an enabled button names its action in full (`设置或修改目标`, `建仓：买入，限价，当日有效`,
//! `建仓：卖出，增加空头持仓，限价，当日有效`, `平仓：买入，买回空头持仓，限价，当日有效`); a disabled
//! one says why: logged out, not an A-share cash row, no targets served (`计`), every share bought
//! today (`今日买入，T+1 次日可卖`), nothing to sell or no whole lot left to buy back (`平`), or its
//! window already open.
//!
//! Amounts are rounded to cents with thousands separators ([`grouped`]); a figure that is not known
//! shows `—`.

use egui::{Button, Color32, Grid, Rect, RichText, ScrollArea, Sense, Ui};
use kunlun_client::{
    bp_pct_text, centi_text, Amount, Ccy, Describe, Lang, Market, Price, RejectCode, Side, TradeClass,
};

use super::columns::{settings_row, Group};
use super::export::{hint_note, of_cell, rgb, sheet, warn_note, ExportTab};
use super::{code_label, error, header_row, hint, price_in, right_aligned_in, row_mark};
use crate::app::{Conn, TradingApp};
use crate::i18n::Texts;
use crate::model::chart::day_text;
use crate::model::columns::{pick, Table, POSITION_COLUMNS, SUMMARY_COLUMNS};
use crate::model::day_pnl::{DayGap, DayPnl, DaySplit, Term};
use crate::model::drawdown::{DrawdownCell, DrawdownLine, DrawdownNode, DrawdownTone, DrawdownView};
use crate::model::export::{Note, Section, Sheet, XCell};
use crate::model::instruments::InstrumentBook;
use crate::model::market::bar_time_label;
use crate::model::money::grouped;
use crate::model::orders::OrderRow;
use crate::model::positions::{
    held_rows, shanghai_day, weights, LivePrices, PositionRow, PositionsState, PriceSource, QueryFailure, Totals,
};
use crate::model::targets::{pct_text, ratio_bp, signed_lots};
use crate::model::ticket::{close_cap, CloseCap, TicketKind};
use crate::model::timefmt::{date_minute, now_us};
use crate::model::working::{both_sides, Working};
use crate::theme;

/// Number of columns of the positions table.
pub(crate) const COLUMNS: usize = 21;

/// The column headers of the positions table, in order.
pub(crate) fn columns(t: &Texts) -> [&'static str; COLUMNS] {
    [
        t.col_actions,
        t.col_instrument,
        t.pos_col_qty,
        t.pos_col_weight,
        t.pos_market_value,
        t.pos_col_avg_cost,
        t.pos_col_liq_cost,
        t.pos_col_last,
        t.pos_col_spread,
        t.pos_col_unrealized_prior,
        t.pos_col_realized_prior,
        t.pos_day_pnl,
        t.pos_col_unrealized_day,
        t.pos_col_realized_day,
        t.pos_col_charges,
        t.pos_col_trading,
        t.pos_col_position_pnl_day,
        t.pos_col_position_pnl,
        t.pos_col_pnl_pct,
        t.pos_col_mdd,
        t.pos_col_recovery,
    ]
}

/// The formulas of the positions table's headers, in column order; empty for none.
pub(crate) fn header_tips(t: &Texts) -> [String; COLUMNS] {
    let none = String::new;
    [
        none(),
        none(),
        none(),
        t.pos_weight_tip.to_string(),
        t.pos_value_tip.to_string(),
        t.pos_avg_cost_tip.to_string(),
        t.pos_liq_cost_tip.to_string(),
        t.pos_last_tip.to_string(),
        t.pos_spread_tip.to_string(),
        t.pos_unrealized_prior_tip.to_string(),
        t.pos_realized_prior_tip.to_string(),
        t.pos_day_pnl_tip.to_string(),
        t.pos_unrealized_day_tip.to_string(),
        t.pos_realized_day_tip.to_string(),
        t.pos_charges_tip.to_string(),
        t.pos_trading_tip.to_string(),
        t.pos_position_pnl_day_tip.to_string(),
        t.pos_position_pnl_tip.to_string(),
        t.pos_pnl_pct_tip.to_string(),
        t.pos_mdd_tip.to_string(),
        t.pos_recovery_tip.to_string(),
    ]
}

/// What a row's action button opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowAction {
    Target,
    Open,
    Close,
}

/// Why the target button of `row` is off: logged out (`active` false), not an A-share cash row,
/// no targets `served`, or a target dialog already open.
pub(crate) fn target_block(
    t: &Texts,
    active: bool,
    row: &PositionRow,
    served: bool,
    dialog_open: bool,
) -> Option<&'static str> {
    if !active {
        Some(t.status_logged_out)
    } else if !row.actions_enabled() {
        Some(t.pos_cna_cash_only)
    } else if !served {
        Some(t.pos_targets_off)
    } else if dialog_open {
        Some(t.pos_dialog_open)
    } else {
        None
    }
}

/// Why the `kind` order button of `row` is off: logged out, not an A-share cash row, nothing the
/// close may take (`close`, [`close_cap`]: no sellable share of a long position, no whole lot left
/// to buy back of a short one), or an order window already open.
pub(crate) fn order_block(
    t: &Texts,
    active: bool,
    row: &PositionRow,
    kind: TicketKind,
    close: Option<CloseCap>,
    ticket_open: bool,
) -> Option<&'static str> {
    if !active {
        Some(t.status_logged_out)
    } else if !row.actions_enabled() {
        Some(t.pos_cna_cash_only)
    } else if kind == TicketKind::Close && close.is_none_or(|c| c.shares == 0) {
        Some(nothing_to_close(t, close))
    } else if ticket_open {
        Some(t.pos_ticket_open)
    } else {
        None
    }
}

/// Why a close takes nothing: every share was bought today (T+1), or no share to sell; for a short
/// position, the working buys cover it, or only an odd lot is left.
pub(crate) fn nothing_to_close(t: &Texts, close: Option<CloseCap>) -> &'static str {
    match close {
        Some(c) if c.side == Side::Buy && c.odd_lot > 0 => t.pos_cover_odd_only,
        Some(c) if c.side == Side::Buy => t.pos_cover_working,
        Some(c) if c.bought_today => t.pos_t1_tomorrow,
        _ => t.pos_nothing_to_sell,
    }
}

/// The window's state the row buttons depend on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Flags {
    /// Logged in
    pub active: bool,
    /// The server serves targets
    pub served: bool,
    /// A target dialog is open
    pub dialog_open: bool,
    /// An order window is open
    pub ticket_open: bool,
}

/// One action button of a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RowButton {
    /// What it opens
    pub action: RowAction,
    /// Its text
    pub label: &'static str,
    /// Its action in full, shown on hover while enabled
    pub hover: &'static str,
    /// Why it is off, if it is
    pub block: Option<&'static str>,
}

/// The action buttons of `row`, the same on both tabs: `计` (target dialog), `建` (open window),
/// `平` (close window), each order window on the side `orders` gives it.
pub(crate) fn buttons(t: &'static Texts, flags: Flags, row: &PositionRow, orders: &RowOrders) -> [RowButton; 3] {
    let close = orders.close;
    let open_hover = match orders.open {
        Some(Side::Sell) if row.qty() < 0 => t.pos_action_add_short_hint,
        Some(Side::Sell) => t.pos_action_open_short_hint,
        _ => t.pos_action_open_hint,
    };
    let close_hover = if close.is_some_and(|c| c.side == Side::Buy) {
        t.pos_action_cover_hint
    } else {
        t.pos_action_close_hint
    };
    [
        RowButton {
            action: RowAction::Target,
            label: t.pos_action_target,
            hover: t.pos_action_target_hint,
            block: target_block(t, flags.active, row, flags.served, flags.dialog_open),
        },
        RowButton {
            action: RowAction::Open,
            label: t.pos_action_open,
            hover: open_hover,
            block: order_block(t, flags.active, row, TicketKind::Open, close, flags.ticket_open),
        },
        RowButton {
            action: RowAction::Close,
            label: t.pos_action_close,
            hover: close_hover,
            block: order_block(t, flags.active, row, TicketKind::Close, close, flags.ticket_open),
        },
    ]
}

/// What one cell shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cell {
    pub text: String,
    /// Colour; `None` for the default
    pub color: Option<Color32>,
    /// Hover text; empty for none. An empty cell with a hover keeps a small area to hover
    pub hover: String,
    /// A number: drawn in the monospace font and right-aligned
    pub number: bool,
    /// Centred in its column instead (a number keeps its font)
    pub centered: bool,
}

impl Cell {
    /// A number.
    pub(crate) fn number(text: String) -> Cell {
        Cell {
            text,
            color: None,
            hover: String::new(),
            number: true,
            centered: false,
        }
    }

    /// A text, left-aligned.
    pub(crate) fn label(text: String) -> Cell {
        Cell {
            text,
            color: None,
            hover: String::new(),
            number: false,
            centered: false,
        }
    }

    pub(crate) fn color(self, color: Option<Color32>) -> Cell {
        Cell { color, ..self }
    }

    pub(crate) fn hover(self, hover: String) -> Cell {
        Cell { hover, ..self }
    }

    /// The cell centred in its column.
    pub(crate) fn centered(self) -> Cell {
        Cell { centered: true, ..self }
    }

    /// Draws the cell in a grid and returns its whole area, whatever its text: the width of its
    /// column (that of its widest cell, as the grid laid it out) and a row's height, more when its
    /// text is wider than the column was. A background laid under cells (the plan's risk tint)
    /// thus covers their columns, also where every text is narrower than the header (a column of
    /// centred `无`).
    pub(crate) fn draw(self, ui: &mut Ui) -> Rect {
        // The grid's cursor is at the cell's top left, and the width left to it is its column's.
        let whole = Rect::from_min_size(
            ui.cursor().min,
            egui::vec2(ui.available_width(), ui.spacing().interact_size.y),
        );
        let (number, centered) = (self.number, self.centered);
        let show = move |ui: &mut Ui| -> Rect {
            if self.text.is_empty() && !self.hover.is_empty() {
                return ui
                    .allocate_response(ui.spacing().interact_size, Sense::hover())
                    .on_hover_text(self.hover)
                    .rect;
            }
            let mut text = RichText::new(self.text);
            if self.number {
                text = text.monospace();
            }
            if let Some(c) = self.color {
                text = text.color(c);
            }
            let shown = ui.label(text);
            let rect = shown.rect;
            if !self.hover.is_empty() {
                shown.on_hover_text(self.hover);
            }
            rect
        };
        let drawn = if centered {
            super::centered(ui, show)
        } else if number {
            right_aligned_in(ui, show).response.rect
        } else {
            show(ui)
        };
        whole.union(drawn)
    }
}

/// The working orders of a row's symbol, the side of its open window and what its close may take
/// (both on A-share cash rows only).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RowOrders {
    pub buy: Working,
    pub sell: Working,
    pub open: Option<Side>,
    pub close: Option<CloseCap>,
}

/// What the rows of both tabs read besides the row itself, taken once per frame.
pub(crate) struct RowEnv<'a> {
    pub t: &'static Texts,
    pub lang: Lang,
    /// Display time zone
    pub tz: &'a str,
    pub flags: Flags,
    pub now_us: u64,
    /// Shanghai day (`YYYYMMDD`)
    pub today: u32,
    /// When the connection last dropped (0: never)
    pub last_disconnect_us: u64,
    /// The open orders
    pub open: Vec<&'a OrderRow>,
    pub positions: &'a PositionsState,
    /// The instrument master, for the names of the symbols and the base prices of the plan
    pub instruments: &'a InstrumentBook,
    /// The latest bar of every A-share symbol, for the plan's previous close
    pub live: &'a LivePrices,
}

impl<'a> RowEnv<'a> {
    /// What `app` shows its rows with at `now_us`.
    pub(crate) fn of(app: &'a TradingApp, now_us: u64) -> RowEnv<'a> {
        RowEnv {
            t: app.t(),
            lang: app.lang,
            tz: app.cfg.tz.as_str(),
            flags: Flags {
                active: matches!(app.conn, Conn::Active(_)),
                served: app.positions.targets_served(),
                dialog_open: app.target_dialog.is_some(),
                ticket_open: app.ticket.is_some(),
            },
            now_us,
            today: shanghai_day(now_us).unwrap_or_default(),
            last_disconnect_us: app.last_disconnect_us,
            open: app.orders.rows(false),
            positions: &app.positions,
            instruments: &app.instruments,
            live: &app.live,
        }
    }

    /// The working orders of `row`'s symbol, the side of its open window (the row's direction, or
    /// for a flat row its target's), and what its close may take: the T+1 sellable shares of a long
    /// position, the whole lots to buy back of a short one.
    pub(crate) fn orders(&self, row: &PositionRow) -> RowOrders {
        let (buy, sell) = both_sides(
            self.open.iter().copied(),
            &row.symbol,
            self.now_us,
            self.last_disconnect_us,
            row.live.price,
        );
        if !row.actions_enabled() {
            return RowOrders {
                buy,
                sell,
                open: None,
                close: None,
            };
        }
        let (qty, target) = (
            row.qty(),
            row.target.as_ref().filter(|t| t.has_target()).and_then(|t| t.side),
        );
        let sold = self.positions.sold_today(row.market, &row.symbol);
        let close = close_cap(
            TicketKind::Close.side_for(qty, target),
            qty,
            row.q_open(),
            sold,
            (buy.shares, sell.shares),
        );
        RowOrders {
            buy,
            sell,
            open: Some(TicketKind::Open.side_for(qty, target)),
            close: Some(close),
        }
    }
}

/// What a click in a table asked for: a symbol for the new order form, a window to open.
#[derive(Debug, Default)]
pub(crate) struct Clicks {
    pick: Option<String>,
    action: Option<(RowAction, String)>,
}

impl Clicks {
    /// Applies the clicks to `app` at `now_us`.
    pub(crate) fn apply(self, app: &mut TradingApp, now_us: u64) {
        if let Some(symbol) = self.pick {
            app.pick_symbol(symbol);
        }
        match self.action {
            Some((RowAction::Target, symbol)) => app.open_target_dialog(&symbol, now_us),
            Some((RowAction::Open, symbol)) => app.open_ticket(TicketKind::Open, &symbol, now_us),
            Some((RowAction::Close, symbol)) => app.open_ticket(TicketKind::Close, &symbol, now_us),
            None => {}
        }
    }
}

/// Draws the actions cell of `row` ([`buttons`]), small buttons whose text never changes.
pub(crate) fn actions_cell(ui: &mut Ui, env: &RowEnv, row: &PositionRow, orders: &RowOrders, clicks: &mut Clicks) {
    ui.horizontal(|ui| {
        for b in buttons(env.t, env.flags, row, orders) {
            let button = ui.add_enabled(b.block.is_none(), Button::new(b.label).small());
            if button.clicked() {
                clicks.action = Some((b.action, row.symbol.clone()));
            }
            button
                .on_hover_text(b.hover)
                .on_disabled_hover_text(b.block.unwrap_or_default());
        }
    });
}

/// Draws the instrument cell of `row`: while logged in a link that fills its code into the new
/// order form.
pub(crate) fn symbol_cell(ui: &mut Ui, env: &RowEnv, row: &PositionRow, clicks: &mut Clicks) {
    let t = env.t;
    let symbol = symbol_text(t, env.instruments, row);
    if env.flags.active {
        let link = ui.link(RichText::new(symbol).monospace());
        if link.clicked() {
            clicks.pick = Some(row.symbol.clone());
        }
        link.on_hover_text(format!("{}\n{}", symbol_hover(t, env.lang, row), t.orders_symbol_hint));
    } else {
        ui.monospace(symbol).on_hover_text(symbol_hover(t, env.lang, row));
    }
}

/// The quantity cell: signed lots for A-shares, units otherwise, with the shares, the quantity at
/// the open, what the close may take and the working orders on hover; empty without a quantity.
pub(crate) fn qty_cell(env: &RowEnv, row: &PositionRow, orders: &RowOrders) -> Cell {
    if row.position.is_none() {
        return Cell::number(String::new());
    }
    Cell::number(row.qty_text()).hover(qty_hover(
        env.t,
        env.lang,
        row,
        (&orders.buy, &orders.sell),
        orders.close,
    ))
}

/// The mark cell: the price alone, grey when stale, its time on hover.
pub(crate) fn last_cell(env: &RowEnv, row: &PositionRow) -> Cell {
    Cell::number(last_price_text(row))
        .color(row.live.stale.then_some(theme::HINT))
        .hover(last_hover(row, env.tz))
}

/// Draws the positions tab: the `设置` row ([`super::columns`]), the summary and the table, each
/// with the columns it is set to show.
pub fn show(app: &mut TradingApp, ui: &mut Ui) {
    let t = app.t();
    let (summary_headers, table_headers) = (summary_labels(t), columns(t));
    let groups = [
        Group {
            table: Table::Summary,
            title: Some(t.cols_summary),
            headers: &summary_headers,
        },
        Group {
            table: Table::Positions,
            title: Some(t.cols_table),
            headers: &table_headers,
        },
    ];
    let picked = settings_row(app, ui, &groups);
    let now = now_us();
    if let Some(pick) = picked {
        super::export::act(app, ui.ctx(), pick, ExportTab::Positions, |app| export_sheet(app, now));
    }
    let all = app.positions.rows(&app.live, now, app.last_disconnect_us);
    let table = held_rows(&all);
    let shares = weights(&table);
    account_summary(ui, app, &all);
    ui.add_space(4.0);
    if table.is_empty() {
        hint(ui, t.pos_empty);
        return;
    }
    let shown = app.hidden_columns.mask(Table::Positions, &POSITION_COLUMNS);
    let env = RowEnv::of(app, now);
    let mut clicks = Clicks::default();
    ScrollArea::both()
        .id_salt("positions")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            Grid::new("positions")
                .striped(true)
                .spacing([12.0, 4.0])
                .show(ui, |ui| {
                    header_row(ui, &pick(&columns(t), &shown), &pick(&header_tips(t), &shown));
                    for (row, weight) in table.iter().zip(shares) {
                        let orders = env.orders(row);
                        if shown[0] {
                            actions_cell(ui, &env, row, &orders, &mut clicks);
                        }
                        if shown[1] {
                            match app.row_marks.symbol(&row.symbol) {
                                None => symbol_cell(ui, &env, row, &mut clicks),
                                Some(mark) => {
                                    ui.horizontal(|ui| {
                                        symbol_cell(ui, &env, row, &mut clicks);
                                        row_mark(ui, mark);
                                    });
                                }
                            }
                        }
                        for (i, cell) in cells(&env, row, &orders, weight).into_iter().enumerate() {
                            if shown[i + 2] {
                                cell.draw(ui);
                            }
                        }
                        ui.end_row();
                    }
                });
        });
    clicks.apply(app, now);
}

/// What the tab exports at `now_us` ([`super::export`]): why the last answer brought no data, the
/// summary with the figures shown (none without any) and the table with the columns shown, without
/// the actions; `暂无持仓` without a row.
pub(crate) fn export_sheet(app: &TradingApp, now_us: u64) -> Sheet {
    let t = app.t();
    let all = app.positions.rows(&app.live, now_us, app.last_disconnect_us);
    let mut notes: Vec<Note> = app
        .positions
        .failure()
        .map(|f| warn_note(failure_text(t, f)))
        .into_iter()
        .collect();
    let mut sections = Vec::new();
    let summary_shown = app.hidden_columns.mask(Table::Summary, &SUMMARY_COLUMNS);
    if summary_shown.contains(&true) {
        let cells = pick(&summary_cells(t, &app.positions.totals(&all)), &summary_shown);
        let headers = cells.iter().map(|c| c.label.to_string()).collect();
        let row = cells
            .into_iter()
            .map(|c| XCell::number(c.value).color(c.color.map(rgb)))
            .collect();
        sections.push(Section::new(headers, vec![row]));
    }
    let table = held_rows(&all);
    if table.is_empty() {
        notes.push(hint_note(t.pos_empty));
        return sheet(app, t.tab_positions, notes, sections);
    }
    let shown = app.hidden_columns.mask(Table::Positions, &POSITION_COLUMNS);
    let env = RowEnv::of(app, now_us);
    let headers = columns(t)
        .iter()
        .zip(&shown)
        .skip(1)
        .filter(|(_, s)| **s)
        .map(|(h, _)| h.to_string())
        .collect();
    let rows = table
        .iter()
        .zip(weights(&table))
        .map(|(row, weight)| {
            let orders = env.orders(row);
            let symbol = shown[1].then(|| XCell::text(symbol_text(t, env.instruments, row)).mono());
            let rest = cells(&env, row, &orders, weight)
                .into_iter()
                .enumerate()
                .filter(|(i, _)| shown[i + 2])
                .map(|(_, c)| of_cell(&c));
            symbol.into_iter().chain(rest).collect()
        })
        .collect();
    sections.push(Section::new(headers, rows));
    sheet(app, t.tab_positions, notes, sections)
}

/// Draws what the positions tab shows above its table: why the last answer brought no data, and
/// the summary table of `all`, every row ([`PositionsState::rows`]), with the figures it is set to
/// show; none of them leaves the summary out.
pub(crate) fn account_summary(ui: &mut Ui, app: &TradingApp, all: &[PositionRow]) {
    let t = app.t();
    if let Some(f) = app.positions.failure() {
        error(ui, failure_text(t, f));
    }
    let shown = app.hidden_columns.mask(Table::Summary, &SUMMARY_COLUMNS);
    if shown.contains(&true) {
        summary(ui, t, &app.positions.totals(all), &shown);
    }
}

/// The labels of the summary's figures, in order ([`summary_cells`]).
pub(crate) fn summary_labels(t: &'static Texts) -> [&'static str; 16] {
    summary_cells(t, &Totals::default()).map(|c| c.label)
}

/// One cell of the summary table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SummaryCell {
    pub label: &'static str,
    /// How the figure is made, shown on hovering the label
    pub tip: String,
    pub value: String,
    pub color: Option<Color32>,
    /// Shown on hovering the value; empty for none
    pub hover: String,
}

/// The summary table's cells, in order: funds, market value, its share of the equity (`持仓占比`),
/// equity, unrealized and realized PnL to yesterday, baseline PnL, today unrealized and realized,
/// fees and taxes, trading PnL, PnL of the day and to date, the PnL to date over the funds put
/// in (`%`, [`share_cell`]), and the account's max drawdown and recovery factor ([`drawdown_cells`]).
/// `—` for the funds, the equity and both shares without a cash answer; an equity below zero as it
/// is; the PnL, its share and the recovery factor coloured. A PnL sum that leaves out positions
/// whose figure is not known has `*` after it and says so on hover.
pub(crate) fn summary_cells(t: &'static Texts, sums: &Totals) -> [SummaryCell; 16] {
    let none = || t.none.to_string();
    let cell = |label: &'static str, tip: String, value: String| SummaryCell {
        label,
        tip,
        value,
        color: None,
        hover: String::new(),
    };
    let pnl = |label: &'static str, tip: String, a: Amount, partial: bool| SummaryCell {
        label,
        tip,
        value: if partial {
            format!("{}*", grouped(a))
        } else {
            grouped(a)
        },
        color: pnl_color(a),
        hover: if partial {
            t.pos_legs_partial.to_string()
        } else {
            String::new()
        },
    };
    let figure = |label: &'static str, tip: &str, c: Cell| SummaryCell {
        label,
        tip: tip.to_string(),
        value: c.text,
        color: c.color,
        hover: c.hover,
    };
    let d = &sums.day;
    let [mdd, recovery] = drawdown_cells(t, &sums.drawdown);
    [
        cell(
            t.pos_cash,
            t.pos_cash_tip.to_string(),
            sums.cash.map_or_else(none, grouped),
        ),
        cell(
            t.pos_total_value,
            t.pos_total_value_tip.to_string(),
            grouped(sums.market_value),
        ),
        share_cell(
            t,
            (t.pos_exposure, t.pos_exposure_tip),
            sums.market_value,
            sums.equity,
            false,
        ),
        cell(
            t.pos_equity,
            t.pos_equity_tip.to_string(),
            sums.equity.map_or_else(none, grouped),
        ),
        pnl(
            t.pos_col_unrealized_prior,
            t.pos_unrealized_prior_tip.to_string(),
            d.to_yesterday,
            false,
        ),
        pnl(
            t.pos_col_realized_prior,
            t.pos_realized_prior_tip.to_string(),
            d.prior_realized,
            false,
        ),
        pnl(t.pos_day_pnl, t.pos_day_pnl_tip.to_string(), d.today, d.today_partial),
        pnl(
            t.pos_col_unrealized_day,
            t.pos_unrealized_day_tip.to_string(),
            d.unrealized,
            d.split_partial,
        ),
        pnl(
            t.pos_col_realized_day,
            t.pos_realized_day_tip.to_string(),
            d.realized,
            d.split_partial,
        ),
        pnl(t.pos_col_charges, t.pos_charges_tip.to_string(), d.charges, false),
        pnl(t.pos_col_trading, t.pos_trading_tip.to_string(), d.trading, false),
        pnl(
            t.pos_col_position_pnl_day,
            t.pos_position_pnl_day_tip.to_string(),
            d.day_total,
            d.today_partial,
        ),
        pnl(
            t.pos_col_position_pnl,
            t.pos_position_pnl_tip.to_string(),
            d.to_date,
            false,
        ),
        share_cell(
            t,
            (t.pos_col_pnl_pct, t.pos_pnl_pct_tip),
            d.to_date,
            sums.deposits,
            true,
        ),
        figure(t.pos_col_mdd, t.pos_mdd_account_tip, mdd),
        figure(t.pos_col_recovery, t.pos_recovery_account_tip, recovery),
    ]
}

/// A summary cell of `num ÷ den` under `label` with its `tip`: in percent with two decimals rounded
/// half away from zero (`79.96%`), its figures on hover (`4,788,000.00 ÷ 5,988,000.00 = 79.96%`),
/// red above zero and green below when `pnl`; `—` without `den` or with one not above zero.
fn share_cell(
    t: &Texts,
    (label, tip): (&'static str, &str),
    num: Amount,
    den: Option<Amount>,
    pnl: bool,
) -> SummaryCell {
    let tip = tip.to_string();
    let Some((den, bp)) = den.and_then(|den| ratio_bp(num, den).map(|bp| (den, bp))) else {
        return SummaryCell {
            label,
            tip,
            value: t.none.to_string(),
            color: None,
            hover: String::new(),
        };
    };
    let value = pct_text(bp);
    let hover = format!("{} ÷ {} = {value}", grouped(num), grouped(den));
    SummaryCell {
        label,
        tip,
        value,
        color: if pnl { pnl_color(num) } else { None },
        hover,
    }
}

/// Draws the summary table: the labels in a row with their tips, each value right-aligned under
/// its centred label, the figures whose place in `shown` is `true` only. A tab narrower than the
/// table scrolls it sideways, so its last figures stay in reach.
fn summary(ui: &mut Ui, t: &'static Texts, sums: &Totals, shown: &[bool]) {
    let cells = pick(&summary_cells(t, sums), shown);
    ScrollArea::horizontal()
        .id_salt("positions_summary_scroll")
        .auto_shrink([false, true])
        .show(ui, |ui| {
            Grid::new("positions_summary")
                .striped(true)
                .spacing([24.0, 2.0])
                .show(ui, |ui| {
                    let (labels, tips): (Vec<&str>, Vec<String>) =
                        cells.iter().map(|c| (c.label, c.tip.clone())).unzip();
                    header_row(ui, &labels, &tips);
                    for c in cells {
                        Cell::number(c.value).color(c.color).hover(c.hover).draw(ui);
                    }
                    ui.end_row();
                });
        });
}

/// The cells of a position's row after its actions and its symbol, in column order; `weight` is
/// its share of the listed value ([`crate::model::positions::weights`]). The `%` and the max
/// drawdown of a CNY row are taken over the account's deposits ([`PositionsState::deposits`]).
fn cells(env: &RowEnv, row: &PositionRow, orders: &RowOrders, weight: Option<i64>) -> Vec<Cell> {
    let t = env.t;
    let held = row.position.as_ref();
    let none = || t.none.to_string();
    let mut out = vec![
        qty_cell(env, row, orders),
        Cell::number(weight_text(weight)),
        Cell::number(held.map_or_else(none, |_| grouped(row.live.market_value))).hover(
            held.map_or_else(String::new, |p| {
                format!("{} {}", t.pos_server_value, grouped(p.figures.market_value))
            }),
        ),
        avg_cost_cell(t, row),
        liq_cost_cell(t, row),
        last_cell(env, row),
        spread_cell(t, row),
    ];
    out.extend(day_cells(t, row));
    let deposits = env.positions.deposits();
    out.push(pnl_pct_cell(t, row, deposits));
    out.extend(drawdown_cells(t, &DrawdownView::of_row(row, deposits)));
    out
}

/// The `最大回撤` and `恢复因子` cells of a row or of the summary ([`DrawdownView`]): the
/// percentage in the default colour (`0.65%`) and the factor red above zero, green below (`-0.16`),
/// `—` for a figure not known; neither turns grey with a stale mark. Their hovers word the view's
/// lines ([`drawdown_line`]), one per line.
pub(crate) fn drawdown_cells(t: &Texts, v: &DrawdownView) -> [Cell; 2] {
    [v.mdd_cell(), v.recovery_cell()].map(|c| drawdown_cell(t, c))
}

fn drawdown_cell(t: &Texts, c: DrawdownCell) -> Cell {
    let hover: Vec<String> = c.hover.iter().map(|line| drawdown_line(t, line)).collect();
    Cell::number(c.text.unwrap_or_else(|| t.none.to_string()))
        .color(tone_color(c.tone))
        .hover(hover.join("\n"))
}

/// One line of a drawdown hover, amounts with thousands separators ([`grouped`]), days as
/// `2026-11-19`:
///
/// ```text
/// 高点 5,459.10 · 当前 -1,040.90 · 回撤 6,500.00 ÷ 1,000,000.00 = 0.65%
/// 起算日 2026-11-19 · 已计入最大回撤 6,000.00
/// 分母为初始资金
/// 本轮盈亏 -1,040.90 ÷ 最大回撤 6,500.00 = -0.16    (the summary: 区间盈亏 …)
/// 区间盈亏 = 至今盈亏 – 起算日 2026-11-19 的至今盈亏
/// 最大回撤 3.03 不足 0.01%，恢复因子记为 0.00
/// 今日结束的一轮 · 最大回撤 0.60% · 恢复因子 0.24
/// 下次收盘后开始计算
/// ```
///
/// Without a percentage the first line stops after the drawdown, and the round that ended today
/// shows `—` for its percentage. In English a column's name inside a line starts in lower case
/// (`Round P&L -1,040.90 ÷ max drawdown 6,500.00 = -0.16`).
pub(crate) fn drawdown_line(t: &Texts, line: &DrawdownLine) -> String {
    match *line {
        DrawdownLine::Fall { high, now, mdd, over } => {
            let fall = format!(
                "{} {} · {} {} · {} {}",
                t.pos_dd_high,
                grouped(high),
                t.pos_dd_now,
                grouped(now),
                t.pos_dd_fall,
                grouped(mdd)
            );
            match over {
                Some((capital, bp)) => format!("{fall} ÷ {} = {}", grouped(capital), bp_pct_text(bp)),
                None => fall,
            }
        }
        DrawdownLine::Since { day, prior_mdd } => {
            format!("{} · {} {}", since_text(t, day), t.pos_dd_prior, grouped(prior_mdd))
        }
        DrawdownLine::CapitalNote => t.pos_dd_capital_note.to_string(),
        DrawdownLine::Ratio { node, pnl, mdd, centi } => {
            let pnl_label = match node {
                DrawdownNode::Position => t.pos_dd_round_pnl,
                DrawdownNode::Account => t.pos_dd_window_pnl,
            };
            format!(
                "{pnl_label} {} ÷ {} {} = {}",
                grouped(pnl),
                inner(t.pos_col_mdd),
                grouped(mdd),
                centi_text(centi)
            )
        }
        DrawdownLine::WindowDef { day } => t.pos_dd_window_def.replace("{day}", &day_text(day)),
        DrawdownLine::BelowOneBp { mdd } => format!("{} {} {}", t.pos_col_mdd, grouped(mdd), t.pos_dd_tiny),
        DrawdownLine::Ended { mdd_bp, centi } => {
            let pct = mdd_bp.map_or_else(|| t.none.to_string(), bp_pct_text);
            format!(
                "{} · {} {pct} · {} {}",
                t.pos_round_ended,
                inner(t.pos_col_mdd),
                inner(t.pos_col_recovery),
                centi_text(centi)
            )
        }
        DrawdownLine::Pending => t.pos_dd_pending.to_string(),
    }
}

/// A column's name inside a hover line: its first letter in lower case (English names start with a
/// capital; Chinese ones have no case and stay as they are).
fn inner(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_ascii_lowercase().to_string() + chars.as_str(),
        None => String::new(),
    }
}

/// The colour of a drawdown figure, those of [`pnl_color`]: red above zero, green below.
fn tone_color(tone: DrawdownTone) -> Option<Color32> {
    match tone {
        DrawdownTone::Default => None,
        DrawdownTone::Gain => Some(theme::PRICE_UP),
        DrawdownTone::Loss => Some(theme::PRICE_DOWN),
    }
}

/// The established cost cell: the FIFO cost of the position left, fees and taxes included, per
/// share or unit (`avg_cost`), two decimals for A-shares; on hover the average price without
/// charges and the start of the round ([`since_text`]) when the server sends rounds; a zero price
/// (`0.00` for A-shares) without a cost, as for a flat row.
pub(crate) fn avg_cost_cell(t: &Texts, row: &PositionRow) -> Cell {
    let Some(p) = row.position.as_ref() else {
        return Cell::number(row.price_text(Price::ZERO));
    };
    let mut lines = vec![format!("{} {}", t.pos_avg_px, avg_text(t, row, p.avg_px))];
    lines.extend(row.running_round().map(|c| since_text(t, c.since_day)));
    Cell::number(row.price_text(p.avg_cost.unwrap_or(Price::ZERO))).hover(lines.join("\n"))
}

/// The liquidation cost cell: the closes of the row's running round per share or unit closed, net
/// of their fees and taxes for a long position (with them added for a short one), two decimals for
/// A-shares, with on hover the quantity closed, their average price without charges and the start
/// of the round (`平仓 2 手 · 成交均价（不含费税） 1712.00 · 起算日 2026-10-30`); a zero price
/// (`0.00` for A-shares) while the round closed nothing. A round that ended today adds
/// `今日结束的上一轮 13.80` to the hover of the round after it, and is the grey figure of a flat row
/// (`今日结束的一轮 · 平仓 25 手` on hover). A zero price as well without a round (a flat row, a
/// server that sends none).
pub(crate) fn liq_cost_cell(t: &Texts, row: &PositionRow) -> Cell {
    let ended = row.ended_round();
    let zero = || row.price_text(Price::ZERO);
    let Some(c) = row.running_round() else {
        return match ended {
            Some((lc, qty)) => Cell::number(row.price_text(lc)).color(Some(theme::HINT)).hover(format!(
                "{} · {}",
                t.pos_round_ended,
                closed_text(t, row, qty)
            )),
            None => Cell::number(zero()),
        };
    };
    let mut lines = Vec::new();
    let text = match c.lc {
        Some(lc) => {
            let avg = avg_text(t, row, c.lc_avg_px(lc.scale));
            lines.push(format!(
                "{} · {} {avg} · {}",
                closed_text(t, row, c.lc_qty),
                t.pos_avg_px,
                since_text(t, c.since_day)
            ));
            row.price_text(lc)
        }
        None => zero(),
    };
    lines.extend(ended.map(|(lc, _)| format!("{} {}", t.pos_round_prev, row.price_text(lc))));
    Cell::number(text).hover(lines.join("\n"))
}

/// The start of a round: `起算日 2026-10-30`, or `上线前持仓` for day 0, a position held before
/// tracking started.
fn since_text(t: &Texts, day: u32) -> String {
    if day == 0 {
        t.pos_round_before_tracking.to_string()
    } else {
        format!("{} {}", t.pos_round_since, day_text(day))
    }
}

/// A quantity closed: `平仓 2 手` in lots for A-shares (`平仓 1.5 手` with an odd lot), `平仓 100000`
/// in units otherwise.
fn closed_text(t: &Texts, row: &PositionRow, qty: i64) -> String {
    if row.market == Market::CnA {
        format!("{} {} {}", t.pos_round_closed, signed_lots(qty), t.pos_lots)
    } else {
        format!("{} {qty}", t.pos_round_closed)
    }
}

/// The P&L to date over the funds put in (`deposits`, the account's CNY `初始资金`, the capital of
/// the summary's `%` and of the max drawdowns), `7.33%`, two decimals rounded half away from zero;
/// red above zero, green below; its figures on hover (`88,000.00 ÷ 1,200,000.00 = 7.33%`); `—`
/// without a position, a CNY row, its figure or funds put in above zero.
pub(crate) fn pnl_pct_cell(t: &Texts, row: &PositionRow, deposits: Option<Amount>) -> Cell {
    let none = || Cell::number(t.none.to_string());
    let (Some(to_date), Some(deposits)) = (
        DayPnl::of(row)
            .filter(|_| row.position.is_some() && row.ccy == Ccy::CNY)
            .map(|d| d.to_date),
        deposits,
    ) else {
        return none();
    };
    let Some(bp) = ratio_bp(to_date, deposits) else {
        return none();
    };
    let text = pct_text(bp);
    Cell::number(text.clone()).color(pnl_color(to_date)).hover(format!(
        "{} ÷ {} = {text}",
        grouped(to_date),
        grouped(deposits)
    ))
}

/// The spread cell: the mark's change from the established cost, `(mark − established cost) ÷
/// established cost`, each as shown, in percent with two decimals rounded half away from zero
/// (`1.87%`); red when it favours the position (above zero for a long one, below zero for a short
/// one), green when against it; its figures on hover (`(1710.00 – 1678.57) ÷ 1678.57 = 1.87%`);
/// `—` without a price or an established cost above zero.
pub(crate) fn spread_cell(t: &Texts, row: &PositionRow) -> Cell {
    let (Some(spread), Some(bp), Some(avg)) = (
        row.spread(),
        row.spread_bp(),
        row.position.as_ref().and_then(|p| p.avg_cost),
    ) else {
        return Cell::number(if row.position.is_some() {
            t.none.to_string()
        } else {
            String::new()
        });
    };
    let text = pct_text(bp);
    let color = match row.qty().signum() {
        1 => pnl_color(spread),
        -1 => pnl_color(-spread),
        _ => None,
    };
    let avg = avg_text(t, row, Some(avg));
    Cell::number(text.clone())
        .color(color)
        .hover(format!("({} – {avg}) ÷ {avg} = {text}", last_price_text(row)))
}

/// The PnL cells of `row` in column order ([`DayPnl`]): unrealized and realized PnL to yesterday,
/// baseline PnL, today unrealized and realized, fees and taxes, trading PnL, PnL of the day and to
/// date, each with its formula's numbers on hover (but realized to yesterday, a figure of the
/// server); `—` without a position.
pub(crate) fn day_cells(t: &Texts, row: &PositionRow) -> [Cell; 9] {
    let (Some(p), Some(d)) = (row.position.as_ref(), DayPnl::of(row)) else {
        return std::array::from_fn(|_| Cell::number(t.none.to_string()));
    };
    let single = |term: Option<Term>| term.map_or_else(String::new, |term| product_hover(row, &[term], term.value));
    let (fee, tax) = (p.figures.fee, p.figures.tax);
    let trading = match d.split {
        Ok(s) => sum_hover(
            &[(true, s.unrealized()), (true, s.realized()), (true, d.charges)],
            d.trading,
        ),
        Err(_) => sum_hover(&[(true, d.inputs.trading), (true, d.charges)], d.trading),
    };
    [
        pnl_cell(d.to_yesterday).hover(single(d.yesterday_term())),
        pnl_cell(d.prior_realized),
        match d.today {
            Some(a) => pnl_cell(a).hover(single(d.today_term())),
            None => Cell::number(t.none.to_string()),
        },
        split_cell(t, d.split, |s| (s.unrealized(), single(Some(s.unrealized_term())))),
        split_cell(t, d.split, |s| (s.realized(), single(Some(s.round_term())))),
        pnl_cell(d.charges).hover(sum_hover(&[(false, fee), (false, tax)], d.charges)),
        pnl_cell(d.trading).hover(trading),
        match (d.today, d.day_total) {
            (Some(today), Some(a)) => pnl_cell(a).hover(sum_hover(&[(true, today), (true, d.trading)], a)),
            _ => Cell::number(t.none.to_string()),
        },
        pnl_cell(d.to_date).hover(d.day_total.map_or_else(String::new, |day| {
            sum_hover(
                &[(true, d.prior_realized), (true, d.to_yesterday), (true, day)],
                d.to_date,
            )
        })),
    ]
}

/// A PnL figure, coloured.
fn pnl_cell(a: Amount) -> Cell {
    Cell::number(grouped(a)).color(pnl_color(a))
}

/// A cell of today's trades: the figure and hover `show` takes from them; empty with
/// `尚未获取当日成交数据` on hover while the matched fills of the day are not known.
fn split_cell(t: &Texts, split: Result<DaySplit, DayGap>, show: impl FnOnce(&DaySplit) -> (Amount, String)) -> Cell {
    match split {
        Ok(s) => {
            let (a, hover) = show(&s);
            pnl_cell(a).hover(hover)
        }
        Err(DayGap::Fills) => Cell::number(String::new()).hover(t.pos_legs_unknown.to_string()),
    }
}

/// `terms` with their numbers in, worth `total`: `100 × (15.00 – 13.00) = 200.00`,
/// `-600 × (28.74 – 28.62) = -72.00`; terms worth zero are left out, and with none left there is no
/// hover.
fn product_hover(row: &PositionRow, terms: &[Term], total: Amount) -> String {
    let shown = products(row, terms);
    if shown.is_empty() {
        return String::new();
    }
    format!("{} = {}", shown.join(" + "), grouped(total))
}

/// The terms of `terms` worth something, with their numbers in (see [`product_hover`]).
fn products(row: &PositionRow, terms: &[Term]) -> Vec<String> {
    terms
        .iter()
        .filter(|term| !term.value.is_zero())
        .map(|term| {
            format!(
                "{} × ({} – {})",
                term.qty,
                row.amount_text(term.minuend),
                row.amount_text(term.subtrahend)
            )
        })
        .collect()
}

/// Amounts added (`true`) or taken off, worth `total`: `5,000.00 + 400.00 – 51.15 – 342.40 =
/// 5,006.45`; an amount after an operator is in parentheses when negative, amounts of zero are
/// left out, and a sum left with one added amount (the figure itself) or none has no hover.
fn sum_hover(terms: &[(bool, Amount)], total: Amount) -> String {
    let shown: Vec<(bool, Amount)> = terms.iter().copied().filter(|(_, a)| !a.is_zero()).collect();
    if shown.is_empty() || matches!(shown[..], [(true, _)]) {
        return String::new();
    }
    let mut text = String::new();
    for (i, (added, a)) in shown.into_iter().enumerate() {
        let amount = if a.is_negative() && (i > 0 || !added) {
            format!("({})", grouped(a))
        } else {
            grouped(a)
        };
        let op = match (i, added) {
            (0, true) => "",
            (0, false) => "– ",
            (_, true) => " + ",
            (_, false) => " – ",
        };
        text.push_str(op);
        text.push_str(&amount);
    }
    format!("{text} = {}", grouped(total))
}

/// `42%`, `-3%`, or empty without a weight.
pub(crate) fn weight_text(weight: Option<i64>) -> String {
    weight.map_or_else(String::new, |p| format!("{p}%"))
}

/// Why the last answer brought no data: `服务器未提供仓位服务` for `4004`,
/// `仓位服务暂不可用 (6003 downstream_unavailable)` for any other status, `持仓查询超时`.
pub(crate) fn failure_text(t: &Texts, f: QueryFailure) -> String {
    match f {
        QueryFailure::Status(code) if code == RejectCode::UnsupportedMessage.as_u16() => t.pos_not_served.to_string(),
        QueryFailure::Status(code) => format!("{} ({})", t.pos_unavailable, code_label(code)),
        QueryFailure::TimedOut => t.pos_timed_out.to_string(),
    }
}

/// `贵州茅台 (600519)` with the name `book` gives (the code alone without one), with `融资` or `融券`
/// after a margin class.
pub(crate) fn symbol_text(t: &Texts, book: &InstrumentBook, row: &PositionRow) -> String {
    let label = book.label(&row.symbol);
    match row.trade_class {
        TradeClass::Cash => label,
        class => format!("{label} {}", class_text(t, class)),
    }
}

fn class_text(t: &Texts, class: TradeClass) -> &'static str {
    match class {
        TradeClass::Cash => t.pos_class_cash,
        TradeClass::MarginBuy => t.pos_class_margin,
        TradeClass::ShortSell => t.pos_class_short,
    }
}

/// `A股 · CNY · 普通`: market, currency and trade class.
fn symbol_hover(t: &Texts, lang: Lang, row: &PositionRow) -> String {
    format!(
        "{} · {} · {}",
        row.market.describe(lang),
        row.ccy,
        class_text(t, row.trade_class)
    )
}

/// Lots of working orders, or `—` without any.
fn working_lots(t: &Texts, w: &Working) -> String {
    if w.any() {
        signed_lots(i64::try_from(w.shares).unwrap_or(i64::MAX))
    } else {
        t.none.to_string()
    }
}

/// Shares, the quantity at the open, what the close may take when known (`close`: the sellable
/// shares, T+1, or the shares to buy back of a short position), and the working orders of both
/// sides.
fn qty_hover(
    t: &Texts,
    lang: Lang,
    row: &PositionRow,
    (buy, sell): (&Working, &Working),
    close: Option<CloseCap>,
) -> String {
    let cna = row.market == Market::CnA;
    let mut lines = Vec::new();
    if cna {
        lines.push(format!("{} {}", t.pos_shares, row.qty()));
    }
    let q_open = if cna {
        signed_lots(row.q_open())
    } else {
        row.q_open().to_string()
    };
    lines.push(format!("{} {q_open}", t.pos_q_open));
    if let Some(c) = close {
        let label = if c.side == Side::Buy {
            t.pos_coverable
        } else {
            t.pos_sellable
        };
        lines.push(format!(
            "{label} {}",
            signed_lots(i64::try_from(c.shares).unwrap_or(i64::MAX))
        ));
    }
    lines.push(format!(
        "{} {} {} / {} {}",
        t.pos_working,
        Side::Buy.describe(lang),
        working_lots(t, buy),
        Side::Sell.describe(lang),
        working_lots(t, sell)
    ));
    lines.join("\n")
}

/// A price of the row's position with two decimals for A-shares, as it is otherwise
/// ([`PositionRow::price_text`]), or `—`.
fn avg_text(t: &Texts, row: &PositionRow, p: Option<Price>) -> String {
    p.map_or_else(|| t.none.to_string(), |p| row.price_text(p))
}

/// The mark of the tables' cells: `1710.00` alone, or `—` without a price.
pub(crate) fn last_price_text(row: &PositionRow) -> String {
    price_in(row.live.price, row.market == Market::CnA)
}

/// The mark of the target dialog and the order windows: `1710.00 10:35` from the latest bar, `·`
/// after it while the bar forms; `1708.00 S` for the server's price; `—` without a price.
pub(crate) fn last_text(t: &Texts, row: &PositionRow, now_us: u64) -> String {
    let f = &row.live;
    let Some(p) = f.price else {
        return t.none.to_string();
    };
    let price = price_in(Some(p), row.market == Market::CnA);
    match f.source {
        PriceSource::Live => {
            let forming = if f.forming { t.pos_mark_forming } else { "" };
            format!("{price} {}{forming}", bar_time_label(f.time_us, now_us))
        }
        PriceSource::Server | PriceSource::None => format!("{price} {}", t.pos_mark_server),
    }
}

/// The time of the mark in `tz`, `2026/11/10 10:35`: the end of the latest bar, or the time of the
/// server's mark; empty without a price or a time (the server's price at the previous close).
pub(crate) fn last_hover(row: &PositionRow, tz: &str) -> String {
    let at = u64::try_from(row.live.time_us).unwrap_or(0);
    if row.live.price.is_none() || at == 0 {
        return String::new();
    }
    date_minute(at, tz)
}

/// Red above zero, green below, the default at zero.
fn pnl_color(a: Amount) -> Option<Color32> {
    if a.is_positive() {
        Some(theme::PRICE_UP)
    } else if a < Amount::ZERO {
        Some(theme::PRICE_DOWN)
    } else {
        None
    }
}

/// Working orders of `side`: `买入 2 手 342,000.00`, or `买入 —` without any.
pub(crate) fn working_text(t: &Texts, lang: Lang, side: Side, w: &Working) -> String {
    if w.any() {
        format!(
            "{} {} {} {}",
            side.describe(lang),
            working_lots(t, w),
            t.pos_lots,
            grouped(w.amount)
        )
    } else {
        format!("{} {}", side.describe(lang), t.none)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use kunlun_client::{
        Ccy, IntradayFigures, MarkKind, PnlAmounts, PositionSnapshot, RoundCosts, TargetSnapshot, TargetSource,
    };

    use super::*;
    use crate::i18n::{EN, ZH_CN};
    use crate::model::day_pnl::tests::{row_at, Day, BASE, SOLD_OUT, WORKED};
    use crate::model::day_pnl::DayTotals;
    use crate::model::instruments::tests::NO_INSTRUMENTS;
    use crate::model::positions::{live_figures, LiveFigures, LivePrice};
    use crate::model::ticket::sell_cap;

    /// 2026-11-09 10:35 Shanghai.
    pub(crate) const NOW: u64 = 1_794_191_700_000_000;
    pub(crate) const DAY: u32 = 20_261_109;
    pub(crate) const TZ: &str = "Asia/Shanghai";

    pub(crate) fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    pub(crate) fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    pub(crate) fn working(shares: u64, amount: &str) -> Working {
        Working {
            shares,
            amount: amt(amount),
            estimated: false,
        }
    }

    pub(crate) fn row(trade_class: TradeClass, live: LiveFigures, position: Option<PositionSnapshot>) -> PositionRow {
        PositionRow {
            market: Market::CnA,
            symbol: "600519".into(),
            trade_class,
            ccy: Ccy::CNY,
            position,
            target: None,
            intraday: None,
            round: None,
            drawdown: None,
            live,
        }
    }

    /// 2,800 shares of 600519, 2,000 at the open, priced by the server at 1,708.00 (a quote of
    /// 10:34, stale) with a previous close of 1,700.00.
    pub(crate) fn snapshot() -> PositionSnapshot {
        PositionSnapshot {
            market: Market::CnA,
            symbol: "600519".into(),
            trade_class: TradeClass::Cash,
            ccy: Ccy::CNY,
            trading_day: DAY,
            q_open: 2_000,
            qty: 2_800,
            lots: 2,
            cost: amt("4700000"),
            avg_cost: Some(px("1678.5714")),
            avg_px: Some(px("1678.5")),
            mark: Some(px("1708.00")),
            mark_kind: MarkKind::Quote,
            mark_ts_us: (NOW - 60_000_000) as i64,
            mark_stale: true,
            prev_close: Some(px("1700.00")),
            fifo_rev: 0,
            figures: PnlAmounts::default(),
        }
    }

    /// No latest bars, for the rows of the tabs' tests.
    pub(crate) static NO_LIVE: std::sync::LazyLock<LivePrices> = std::sync::LazyLock::new(LivePrices::default);

    /// The rows' surroundings: logged in, targets served, nothing open, no orders.
    pub(crate) fn env<'a>(t: &'static Texts, lang: Lang, positions: &'a PositionsState) -> RowEnv<'a> {
        RowEnv {
            t,
            lang,
            tz: TZ,
            flags: Flags {
                active: true,
                served: true,
                dialog_open: false,
                ticket_open: false,
            },
            now_us: NOW,
            today: DAY,
            last_disconnect_us: 0,
            open: Vec::new(),
            positions,
            instruments: &NO_INSTRUMENTS,
            live: &NO_LIVE,
        }
    }

    /// The close of a long position that may sell `shares`.
    pub(crate) fn sell(shares: u64) -> Option<CloseCap> {
        Some(CloseCap {
            side: Side::Sell,
            shares,
            odd_lot: 0,
            bought_today: false,
        })
    }

    /// The close of a short position that may buy back `shares`, leaving `odd_lot`.
    fn cover(shares: u64, odd_lot: u64) -> Option<CloseCap> {
        Some(CloseCap {
            side: Side::Buy,
            shares,
            odd_lot,
            bought_today: false,
        })
    }

    /// The orders of a row whose open window is on `open` and whose close takes `close`.
    fn sides(open: Side, close: Option<CloseCap>) -> RowOrders {
        RowOrders {
            open: Some(open),
            close,
            ..RowOrders::default()
        }
    }

    /// The formula of today unrealized.
    const UNREALIZED_DAY: &str = "当日未配对数量 × (标价 – 未配对成交均价)";
    /// The formula of today realized.
    const REALIZED_DAY: &str = "当日回转数量 × (回转卖出均价 – 回转买入均价)";

    #[test]
    fn the_summary_names_the_cny_figures_and_how_they_are_made() {
        let day = DayTotals {
            to_yesterday: amt("62600"),
            prior_realized: amt("1000"),
            today: amt("20000"),
            unrealized: amt("4000"),
            realized: amt("1400"),
            charges: amt("-393.55"),
            trading: amt("5006.45"),
            day_total: amt("25006.45"),
            to_date: amt("88606.45"),
            today_partial: false,
            split_partial: false,
        };
        let sums = Totals {
            cash: Some(amt("1200000")),
            deposits: Some(amt("1200000")),
            market_value: amt("4788000"),
            equity: Some(amt("5988000")),
            day,
            ..Totals::default()
        };
        let cells = summary_cells(&ZH_CN, &sums);
        let shown: Vec<(&str, &str)> = cells.iter().map(|c| (c.label, c.value.as_str())).collect();
        assert_eq!(
            shown,
            [
                ("资金", "1,200,000.00"),
                ("总市值", "4,788,000.00"),
                ("持仓占比", "79.96%"),
                ("总资产", "5,988,000.00"),
                ("至昨未实现", "62,600.00"),
                ("至昨已实现", "1,000.00"),
                ("基准损益", "20,000.00"),
                ("今日未实现", "4,000.00"),
                ("今日已实现", "1,400.00"),
                ("费税", "-393.55"),
                ("交易损益", "5,006.45"),
                ("今日盈亏", "25,006.45"),
                ("至今盈亏", "88,606.45"),
                ("%", "7.38%"),
                ("最大回撤", "—"),
                ("恢复因子", "—"),
            ]
        );
        let (up, down) = (Some(theme::PRICE_UP), Some(theme::PRICE_DOWN));
        assert_eq!(
            cells.clone().map(|c| c.color),
            [None, None, None, None, up, up, up, up, up, down, up, up, up, up, None, None]
        );
        // Every figure is known: only the two shares have a hover, with their figures; the
        // account's drawdown is not known (`—`, without a hover).
        let mut hovers = cells.clone().map(|c| c.hover);
        assert_eq!(
            (hovers[2].as_str(), hovers[13].as_str()),
            (
                "4,788,000.00 ÷ 5,988,000.00 = 79.96%",
                "88,606.45 ÷ 1,200,000.00 = 7.38%"
            )
        );
        hovers[2].clear();
        hovers[13].clear();
        assert!(hovers.iter().all(String::is_empty), "{hovers:?}");
        // Formulas only.
        assert_eq!(
            cells.map(|c| c.tip),
            [
                "初始资金 + 已实现损益 – 持仓成本",
                "(数量 × 标价) 总和",
                "总市值 ÷ 总资产",
                "资金 + 总市值",
                "日初持仓 × (昨收 – 日初成本)",
                "开仓以来已实现损益 (含费税)，不含今日",
                "日初持仓 × (标价 – 昨收)",
                UNREALIZED_DAY,
                REALIZED_DAY,
                "– 今日手续费 – 今日税",
                "今日未实现 + 今日已实现 + 费税",
                "基准损益 + 交易损益",
                "至昨已实现 + 至昨未实现 + 今日盈亏",
                "至今盈亏 ÷ 初始资金",
                "至今盈亏自高点的最大回落 ÷ 初始资金",
                "区间盈亏 ÷ 最大回撤金额；最大回撤为 0 时为 0.00",
            ]
        );
        let en = summary_cells(&EN, &sums);
        assert_eq!(
            en.clone().map(|c| c.label),
            [
                "Funds",
                "Market value",
                "Exposure",
                "Equity",
                "Unrealized to yesterday",
                "Realized to yesterday",
                "Baseline P&L",
                "Today unrealized",
                "Today realized",
                "Fees and taxes",
                "Trading P&L",
                "Today's P&L",
                "P&L to date",
                "%",
                "Max drawdown",
                "Recovery factor",
            ]
        );
        assert_eq!(
            (en[14].tip.as_str(), en[15].tip.as_str()),
            (
                "Largest fall of the P&L to date from its high ÷ deposits",
                "P&L since the start day ÷ max drawdown amount; 0.00 without a drawdown",
            )
        );
        assert_eq!(
            (
                en[0].tip.as_str(),
                en[1].tip.as_str(),
                en[2].tip.as_str(),
                en[3].tip.as_str()
            ),
            (
                "Deposits + realized P&L – cost of open positions",
                "Sum of (quantity × mark)",
                "Market value ÷ equity",
                "Funds + market value",
            )
        );
        assert_eq!(
            (en[4].tip.as_str(), en[6].tip.as_str()),
            (
                "Start-of-day position × (previous close – start-of-day cost)",
                "Start-of-day position × (mark – previous close)"
            )
        );
        assert_eq!(
            en[5].tip,
            "Realized P&L since the position was opened, fees and taxes included, before today"
        );
        assert_eq!(
            (en[7].tip.as_str(), en[8].tip.as_str(), en[9].tip.as_str()),
            (
                "Unmatched quantity of the day × (mark – average unmatched price)",
                "Round-trip quantity of the day × (average round-trip sell price – average round-trip buy price)",
                "– today's fees – today's taxes",
            )
        );
        assert_eq!(
            (
                en[10].tip.as_str(),
                en[11].tip.as_str(),
                en[12].tip.as_str(),
                en[13].tip.as_str()
            ),
            (
                "Today unrealized + today realized + fees and taxes",
                "Baseline P&L + trading P&L",
                "Realized to yesterday + unrealized to yesterday + today's P&L",
                "P&L to date ÷ deposits",
            )
        );
        // Positions whose figure is not known: the sums leave them out, with `*` and a hover.
        let partial = Totals {
            day: DayTotals {
                today_partial: true,
                split_partial: true,
                ..day
            },
            ..sums
        };
        let cells = summary_cells(&ZH_CN, &partial);
        assert_eq!(
            cells.clone().map(|c| c.value)[4..13],
            [
                "62,600.00",
                "1,000.00",
                "20,000.00*",
                "4,000.00*",
                "1,400.00*",
                "-393.55",
                "5,006.45",
                "25,006.45*",
                "88,606.45"
            ]
        );
        let gap = "部分代码尚未获取当日成交数据";
        assert_eq!(
            cells.clone().map(|c| c.hover)[4..13],
            ["", "", gap, gap, gap, "", "", gap, ""]
        );
        assert_eq!(cells[7].color, up);
        assert_eq!(
            summary_cells(&EN, &partial)[7].hover,
            "Today's fills of some symbols are not known yet"
        );
        // Without a cash answer: no funds and no equity; the other cells stay. A day lost on the
        // position of the open: each PnL in its own colour.
        let lost = DayTotals {
            to_yesterday: amt("-100"),
            today: amt("-12445.6"),
            unrealized: amt("100"),
            realized: amt("-50"),
            charges: amt("-10"),
            trading: amt("40"),
            day_total: amt("-12405.6"),
            to_date: amt("-12505.6"),
            ..DayTotals::default()
        };
        let none = Totals {
            cash: None,
            deposits: None,
            equity: None,
            day: lost,
            ..sums
        };
        let cells = summary_cells(&ZH_CN, &none);
        assert_eq!(
            cells.clone().map(|c| c.value),
            [
                "—",
                "4,788,000.00",
                "—",
                "—",
                "-100.00",
                "0.00",
                "-12,445.60",
                "100.00",
                "-50.00",
                "-10.00",
                "40.00",
                "-12,405.60",
                "-12,505.60",
                "—",
                "—",
                "—"
            ]
        );
        assert_eq!(
            cells.clone().map(|c| c.color),
            [None, None, None, None, down, None, down, up, down, down, up, down, down, None, None, None]
        );
        assert!(cells[2].hover.is_empty() && cells[13].hover.is_empty());
        // The same loss with the funds put in: green, -12,505.60 ÷ 1,200,000.00 = -1.04%.
        let cells = summary_cells(&ZH_CN, &Totals { day: lost, ..sums });
        assert_eq!(
            (cells[13].value.as_str(), cells[13].color, cells[13].hover.as_str()),
            ("-1.04%", down, "-12,505.60 ÷ 1,200,000.00 = -1.04%")
        );
        // An equity below zero is shown as it is: funds of -1,053,448.55 and a value of 1,000,000.00.
        let negative = Totals {
            cash: Some(amt("-1053448.55")),
            deposits: Some(Amount::ZERO),
            market_value: amt("1000000"),
            equity: Some(amt("-53448.55")),
            day: DayTotals {
                to_yesterday: amt("-1"),
                to_date: amt("-1"),
                ..DayTotals::default()
            },
            ..Totals::default()
        };
        let cells = summary_cells(&ZH_CN, &negative);
        // Nothing put in and an equity below zero: neither share has a divisor.
        assert_eq!(
            cells.clone().map(|c| c.value),
            [
                "-1,053,448.55",
                "1,000,000.00",
                "—",
                "-53,448.55",
                "-1.00",
                "0.00",
                "0.00",
                "0.00",
                "0.00",
                "0.00",
                "0.00",
                "0.00",
                "-1.00",
                "—",
                "—",
                "—"
            ]
        );
        assert_eq!(
            (cells[3].color, cells[4].color, cells[5].color, cells[13].color),
            (None, down, None, None)
        );
        let zero = Totals {
            cash: Some(Amount::ZERO),
            equity: Some(Amount::ZERO),
            ..negative
        };
        let cells = summary_cells(&ZH_CN, &zero);
        assert_eq!((cells[2].value.as_str(), cells[3].value.as_str()), ("—", "0.00"));
        // Short positions only: a share below zero, not coloured.
        let short = Totals {
            cash: Some(amt("1200000")),
            market_value: amt("-300000"),
            equity: Some(amt("900000")),
            ..negative
        };
        let cells = summary_cells(&ZH_CN, &short);
        assert_eq!((cells[2].value.as_str(), cells[2].color), ("-33.33%", None));
    }

    #[test]
    fn the_headers_of_figures_show_their_formulas() {
        let tips = header_tips(&ZH_CN);
        let named: Vec<(&str, &str)> = columns(&ZH_CN)
            .into_iter()
            .zip(tips.iter().map(String::as_str))
            .filter(|(_, tip)| !tip.is_empty())
            .collect();
        assert_eq!(
            named,
            [
                ("贡献比率", "|市值| ÷ 各持仓 |市值| 总和"),
                ("市值", "数量 × 标价"),
                ("建仓成本", "FIFO 剩余持仓成本（含费税）÷ 数量"),
                ("平仓成本", "本轮平仓成交（扣费税）÷ 平仓数量，持仓归零后重新起算"),
                ("标价", "最新 5 分钟 K 线收盘价；没有时为服务器标价"),
                ("%", "(标价 – 建仓成本) ÷ 建仓成本"),
                ("至昨未实现", "日初持仓 × (昨收 – 日初成本)"),
                ("至昨已实现", "开仓以来已实现损益 (含费税)，不含今日"),
                ("基准损益", "日初持仓 × (标价 – 昨收)"),
                ("今日未实现", UNREALIZED_DAY),
                ("今日已实现", REALIZED_DAY),
                ("费税", "– 今日手续费 – 今日税"),
                ("交易损益", "今日未实现 + 今日已实现 + 费税"),
                ("今日盈亏", "基准损益 + 交易损益"),
                ("至今盈亏", "至昨已实现 + 至昨未实现 + 今日盈亏"),
                ("%", "至今盈亏 ÷ 初始资金"),
                ("最大回撤", "本轮盈亏自高点的最大回落 ÷ 初始资金；持仓归零后重新起算"),
                ("恢复因子", "本轮盈亏 ÷ 最大回撤金额；最大回撤为 0 时为 0.00"),
            ]
        );
        // One line each; no description.
        assert_eq!((tips.len(), columns(&ZH_CN).len()), (COLUMNS, 21));
        for (tip, lines) in tips
            .iter()
            .zip([0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1])
        {
            assert_eq!(tip.lines().count(), lines, "{tip:?}");
            assert!(
                !tip.contains("盘中固定不变") && !tip.contains("今日不操作时的损益"),
                "{tip:?}"
            );
        }
        // A figure in the summary and in a header has the same label and tip in both.
        let summary = summary_cells(&ZH_CN, &Totals::default());
        for (cell, col) in (4..13).zip(9..18) {
            assert_eq!(
                (summary[cell].label, summary[cell].tip.as_str()),
                (columns(&ZH_CN)[col], tips[col].as_str())
            );
        }
        // The drawdown has the same labels; the summary's tips are the account's, whose window does
        // not start again (`区间盈亏`), the rows' those of the round (`本轮盈亏`).
        for (cell, col) in [(14, 19), (15, 20)] {
            assert_eq!(summary[cell].label, columns(&ZH_CN)[col]);
            assert_ne!(summary[cell].tip, tips[col]);
        }
        let en = header_tips(&EN);
        assert_eq!((en[5].as_str(), en[6].as_str()), (
            "FIFO cost of the position left (fees and taxes included) ÷ quantity",
            "Closes of the round (net of fees and taxes) ÷ quantity closed; starts again once the position is back to zero",
        ));
        assert_eq!(en[7], "Close of the latest 5-minute bar; the server's mark without one");
        assert_eq!(
            (en[8].as_str(), en[18].as_str()),
            ("(Mark – established cost) ÷ established cost", "P&L to date ÷ deposits")
        );
        assert_eq!((en[19].as_str(), en[20].as_str()), (
            "Largest fall of the round's P&L from its high ÷ deposits; starts again once the position is back to zero",
            "Round P&L ÷ max drawdown amount; 0.00 without a drawdown",
        ));
        assert_eq!(
            en[12],
            "Unmatched quantity of the day × (mark – average unmatched price)"
        );
        assert_eq!(
            (en[15].as_str(), en[16].as_str()),
            (
                "Today unrealized + today realized + fees and taxes",
                "Baseline P&L + trading P&L"
            )
        );
    }

    /// `x` as an owned string.
    fn s(x: &str) -> String {
        x.to_string()
    }

    /// The CNY row of a cash answer with deposits of 1,000,000.00 (the funds, 951,459.10).
    fn million_deposits() -> kunlun_client::CashSnapshot {
        kunlun_client::CashSnapshot {
            ccy: Ccy::CNY,
            transfers: amt("1000000"),
            flows: Amount::ZERO,
            cash: amt("951459.1"),
            orders: Amount::ZERO,
            margin: Amount::ZERO,
            recallable: Amount::ZERO,
        }
    }

    /// The texts, colours and hovers of the last two cells of `row`'s cells, the drawdown's.
    fn drawdown_of(e: &RowEnv, row: &PositionRow) -> [(String, Option<Color32>, String); 2] {
        let c = cells(e, row, &RowOrders::default(), None);
        assert_eq!(c.len() + 2, COLUMNS);
        assert!(
            c[17..].iter().all(|c| c.number && !c.centered),
            "numbers, right-aligned"
        );
        [c[17].clone(), c[18].clone()].map(|c| (c.text, c.color, c.hover))
    }

    #[test]
    fn a_rows_drawdown_shows_the_round_over_the_deposits() {
        use crate::model::drawdown::tests::{ended, row as dd_row, track, window, D6, D7, D7_AGAIN, D7_SOLD};
        use kunlun_client::DrawdownTrack;

        let mut state = PositionsState::default();
        state.cash = vec![million_deposits()];
        let (zh, en) = (env(&ZH_CN, Lang::ZhCn, &state), env(&EN, Lang::En, &state));
        let (up, down) = (Some(theme::PRICE_UP), Some(theme::PRICE_DOWN));
        // The round since 2026-11-19 at 0, high 5,459.10, 6,000.00 below it as the server counted it;
        // at 9.50 it is 6,500.00 below: 0.65% of the deposits, -1,040.90 ÷ 6,500.00 = -0.16 in green.
        let since = track(Some(window(D7, "0", "5459.1", "6000")), None);
        let r = dd_row(&D6, Some("9.5"), since);
        assert_eq!(drawdown_of(&zh, &r), [
            (
                s("0.65%"),
                None,
                s("高点 5,459.10 · 当前 -1,040.90 · 回撤 6,500.00 ÷ 1,000,000.00 = 0.65%\n起算日 2026-11-19 · 已计入最大回撤 6,000.00\n分母为初始资金"),
            ),
            (s("-0.16"), down, s("本轮盈亏 -1,040.90 ÷ 最大回撤 6,500.00 = -0.16")),
        ]);
        assert_eq!(drawdown_of(&en, &r), [
            (
                s("0.65%"),
                None,
                s("High 5,459.10 · Now -1,040.90 · Drawdown 6,500.00 ÷ 1,000,000.00 = 0.65%\nSince 2026-11-19 · Max drawdown counted so far 6,000.00\nOver deposits"),
            ),
            (s("-0.16"), down, s("Round P&L -1,040.90 ÷ max drawdown 6,500.00 = -0.16")),
        ]);
        // The row's `%` is over the deposits like the max drawdown, not over the funds (951,459.10).
        assert_eq!(
            cells(&zh, &r, &RowOrders::default(), None)[16].hover,
            "-1,040.90 ÷ 1,000,000.00 = -0.10%"
        );
        // Back up at 9.80: back to the max drawdown the server counted, the factor red.
        let [mdd, recovery] = drawdown_of(&zh, &dd_row(&D6, Some("9.8"), since));
        assert_eq!(
            (mdd.0.as_str(), mdd.1, recovery.0.as_str(), recovery.1),
            ("0.60%", None, "0.08", up)
        );
        // A stale mark greys neither.
        let mut stale = r.clone();
        stale.live.stale = true;
        let [mdd, recovery] = drawdown_of(&zh, &stale);
        assert_eq!(
            (mdd.1, recovery.1, last_cell(&zh, &stale).color),
            (None, down, Some(theme::HINT))
        );

        // Sold out today: 0.00% and 0.00, the round that ended on hover.
        let sold = dd_row(&D7_SOLD, None, track(None, ended("6000", "1429.1")));
        let line = s("今日结束的一轮 · 最大回撤 0.60% · 恢复因子 0.24");
        assert_eq!(
            drawdown_of(&zh, &sold),
            [(s("0.00%"), None, line.clone()), (s("0.00"), None, line.clone())]
        );
        assert_eq!(
            drawdown_of(&en, &sold)[1].2,
            "Round ended today · max drawdown 0.60% · recovery factor 0.24"
        );
        // Bought again: at the fill its fees are a fall below 0.01%, so 0.00% and 0.00, and said so.
        let again = track(Some(window(D7, "1429.1", "1429.1", "0")), ended("6000", "1429.1"));
        let [mdd, recovery] = drawdown_of(&zh, &dd_row(&D7_AGAIN, None, again));
        assert_eq!(
            (mdd.0.as_str(), recovery.0.as_str(), recovery.1),
            ("0.00%", "0.00", None)
        );
        assert_eq!(
            recovery.2,
            format!("最大回撤 3.03 不足 0.01%，恢复因子记为 0.00\n{line}")
        );
        assert_eq!(mdd.2, format!("高点 0.00 · 当前 -3.03 · 回撤 3.03 ÷ 1,000,000.00 = 0.00%\n起算日 2026-11-19 · 已计入最大回撤 0.00\n分母为初始资金\n{line}"));
        assert_eq!(
            drawdown_of(&en, &dd_row(&D7_AGAIN, None, again))[1].2,
            "Max drawdown 3.03 is below 0.01%; recovery factor shown as 0.00\nRound ended today · max drawdown 0.60% · recovery factor 0.24"
        );
        // At the 10.00 close: 0.03% and -1.00.
        let [mdd, recovery] = drawdown_of(&zh, &dd_row(&D7_AGAIN, Some("10"), again));
        assert_eq!(
            (mdd.0.as_str(), recovery.0.as_str(), recovery.1),
            ("0.03%", "-1.00", down)
        );
        assert_eq!(
            recovery.2,
            format!("本轮盈亏 -303.03 ÷ 最大回撤 303.03 = -1.00\n{line}")
        );

        // Held without a window: — and —, starting at the next close.
        let pending = dd_row(&D6, Some("9.5"), DrawdownTrack::default());
        assert_eq!(
            drawdown_of(&zh, &pending),
            [(s("—"), None, s("下次收盘后开始计算")), (s("—"), None, String::new())]
        );
        assert_eq!(drawdown_of(&en, &pending)[0].2, "Starts at the next close");
        // A server without drawdowns: — and —, no hover.
        let older = PositionRow {
            drawdown: None,
            ..r.clone()
        };
        assert_eq!(
            drawdown_of(&zh, &older),
            [(s("—"), None, String::new()), (s("—"), None, String::new())]
        );

        // Without a cash answer: no percentage; the factor by the amounts, no note on the capital,
        // and the round that ended without its percentage.
        let none = PositionsState::default();
        let bare = env(&ZH_CN, Lang::ZhCn, &none);
        assert_eq!(
            drawdown_of(&bare, &r),
            [
                (
                    s("—"),
                    None,
                    s("高点 5,459.10 · 当前 -1,040.90 · 回撤 6,500.00\n起算日 2026-11-19 · 已计入最大回撤 6,000.00")
                ),
                (s("-0.16"), down, s("本轮盈亏 -1,040.90 ÷ 最大回撤 6,500.00 = -0.16")),
            ]
        );
        assert_eq!(
            drawdown_of(&bare, &sold),
            [
                (s("—"), None, s("今日结束的一轮 · 最大回撤 — · 恢复因子 0.24")),
                (s("0.00"), None, s("今日结束的一轮 · 最大回撤 — · 恢复因子 0.24")),
            ]
        );
        // A row in another currency: the CNY deposits are not its capital.
        let usd = PositionRow {
            ccy: Ccy::USD,
            ..r.clone()
        };
        assert_eq!(drawdown_of(&zh, &usd)[0].0, "—");
    }

    #[test]
    fn the_summarys_drawdown_is_the_accounts() {
        use crate::model::drawdown::tests::{ended, row as dd_row, track, window, D6, D7, D7_AGAIN};
        use crate::model::drawdown::AccountWindow;
        use crate::model::positions::totals_with;

        let cash = million_deposits();
        let (up, down) = (Some(theme::PRICE_UP), Some(theme::PRICE_DOWN));
        // The account since 2026-11-19 at 0, high 5,459.10, max drawdown 6,000.00; at the close
        // after its position was sold and bought again it made 1,126.07: 0.60% and 0.19.
        let account = AccountWindow::Known(Some(window(D7, "0", "5459.1", "6000")));
        let again = dd_row(
            &D7_AGAIN,
            Some("10"),
            track(Some(window(D7, "1429.1", "1429.1", "0")), ended("6000", "1429.1")),
        );
        let sums = totals_with(Some(&cash), account, &[again]);
        let cells = summary_cells(&ZH_CN, &sums);
        let shown: Vec<(&str, &str, Option<Color32>, &str, &str)> = cells[14..]
            .iter()
            .map(|c| (c.label, c.value.as_str(), c.color, c.hover.as_str(), c.tip.as_str()))
            .collect();
        assert_eq!(shown, [
            (
                "最大回撤",
                "0.60%",
                None,
                "高点 5,459.10 · 当前 1,126.07 · 回撤 6,000.00 ÷ 1,000,000.00 = 0.60%\n起算日 2026-11-19 · 已计入最大回撤 6,000.00\n分母为初始资金",
                "至今盈亏自高点的最大回落 ÷ 初始资金",
            ),
            (
                "恢复因子",
                "0.19",
                up,
                "区间盈亏 1,126.07 ÷ 最大回撤 6,000.00 = 0.19\n区间盈亏 = 至今盈亏 – 起算日 2026-11-19 的至今盈亏",
                "区间盈亏 ÷ 最大回撤金额；最大回撤为 0 时为 0.00",
            ),
        ]);
        // The third line of the max drawdown's hover says what it is over; the `%` beside it is
        // over the deposits too.
        assert_eq!(cells[13].hover, "1,126.07 ÷ 1,000,000.00 = 0.11%");
        let en = summary_cells(&EN, &sums);
        assert_eq!(
            (en[14].hover.as_str(), en[15].hover.as_str()),
            (
                "High 5,459.10 · Now 1,126.07 · Drawdown 6,000.00 ÷ 1,000,000.00 = 0.60%\nSince 2026-11-19 · Max drawdown counted so far 6,000.00\nOver deposits",
                "P&L since the start day 1,126.07 ÷ max drawdown 6,000.00 = 0.19\nP&L since the start day = P&L to date – P&L to date on the start day",
            )
        );
        // At 9.50 on the day before, the account fell to -1,040.90: 0.65% and -0.16 in green.
        let held = [dd_row(
            &D6,
            Some("9.5"),
            track(Some(window(D7, "0", "5459.1", "6000")), None),
        )];
        let cells = summary_cells(&ZH_CN, &totals_with(Some(&cash), account, &held));
        assert_eq!(
            (cells[14].value.as_str(), cells[15].value.as_str(), cells[15].color),
            ("0.65%", "-0.16", down)
        );
        // Before the account's first close: — and —, starting at the next close.
        let cells = summary_cells(&ZH_CN, &totals_with(Some(&cash), AccountWindow::Known(None), &held));
        assert_eq!(
            cells[14..]
                .iter()
                .map(|c| (c.value.as_str(), c.hover.as_str()))
                .collect::<Vec<_>>(),
            [("—", "下次收盘后开始计算"), ("—", "")]
        );
        // A server without drawdowns: — and —, no hover.
        let cells = summary_cells(&ZH_CN, &totals_with(Some(&cash), AccountWindow::Unknown, &held));
        assert!(
            cells[14..]
                .iter()
                .all(|c| c.value == "—" && c.hover.is_empty() && c.color.is_none()),
            "{:?}",
            &cells[14..]
        );
        // Without a cash answer: no percentage and no note, the factor by the amounts.
        let cells = summary_cells(&ZH_CN, &totals_with(None, account, &held));
        assert_eq!((cells[14].value.as_str(), cells[15].value.as_str()), ("—", "-0.16"));
        assert_eq!(
            cells[14].hover,
            "高点 5,459.10 · 当前 -1,040.90 · 回撤 6,500.00\n起算日 2026-11-19 · 已计入最大回撤 6,000.00"
        );
    }

    #[test]
    fn drawdown_lines_are_worded_in_both_languages() {
        use crate::model::drawdown::DrawdownLine as L;
        let line = |t: &Texts, l: L| drawdown_line(t, &l);
        let fall = L::Fall {
            high: amt("5459.1"),
            now: amt("-1040.9"),
            mdd: amt("6500"),
            over: Some((amt("1000000"), 65)),
        };
        assert_eq!(
            line(&ZH_CN, fall),
            "高点 5,459.10 · 当前 -1,040.90 · 回撤 6,500.00 ÷ 1,000,000.00 = 0.65%"
        );
        let ratio = |node| L::Ratio {
            node,
            pnl: amt("-1040.9"),
            mdd: amt("6500"),
            centi: -16,
        };
        assert_eq!(
            line(&ZH_CN, ratio(DrawdownNode::Position)),
            "本轮盈亏 -1,040.90 ÷ 最大回撤 6,500.00 = -0.16"
        );
        assert_eq!(
            line(&ZH_CN, ratio(DrawdownNode::Account)),
            "区间盈亏 -1,040.90 ÷ 最大回撤 6,500.00 = -0.16"
        );
        assert_eq!(
            line(&EN, ratio(DrawdownNode::Account)),
            "P&L since the start day -1,040.90 ÷ max drawdown 6,500.00 = -0.16"
        );
        // No drawdown at all: 0.00, in the default colour.
        assert_eq!(
            line(
                &ZH_CN,
                L::Ratio {
                    node: DrawdownNode::Position,
                    pnl: amt("398.04"),
                    mdd: Amount::ZERO,
                    centi: 0
                }
            ),
            "本轮盈亏 398.04 ÷ 最大回撤 0.00 = 0.00"
        );
        assert_eq!(tone_color(DrawdownTone::Default), None);
        assert_eq!(
            line(&ZH_CN, L::BelowOneBp { mdd: amt("1.96") }),
            "最大回撤 1.96 不足 0.01%，恢复因子记为 0.00"
        );
        assert_eq!(
            line(
                &ZH_CN,
                L::Ended {
                    mdd_bp: Some(7),
                    centi: -29
                }
            ),
            "今日结束的一轮 · 最大回撤 0.07% · 恢复因子 -0.29"
        );
        assert_eq!(
            line(&EN, L::Ended { mdd_bp: None, centi: 0 }),
            "Round ended today · max drawdown — · recovery factor 0.00"
        );
        assert_eq!(
            line(&ZH_CN, L::WindowDef { day: 20_261_119 }),
            "区间盈亏 = 至今盈亏 – 起算日 2026-11-19 的至今盈亏"
        );
        assert_eq!(
            [L::CapitalNote, L::Pending].map(|l| line(&ZH_CN, l)),
            ["分母为初始资金", "下次收盘后开始计算"]
        );
        assert_eq!(
            line(
                &ZH_CN,
                L::Since {
                    day: 20_261_119,
                    prior_mdd: amt("6000")
                }
            ),
            "起算日 2026-11-19 · 已计入最大回撤 6,000.00"
        );
        assert_eq!(
            (inner("Max drawdown"), inner("最大回撤"), inner("")),
            (s("max drawdown"), s("最大回撤"), String::new())
        );
    }

    #[test]
    fn failures_name_their_cause() {
        assert_eq!(failure_text(&ZH_CN, QueryFailure::Status(4004)), "服务器未提供仓位服务");
        assert_eq!(
            failure_text(&ZH_CN, QueryFailure::Status(6003)),
            "仓位服务暂不可用 (6003 downstream_unavailable)"
        );
        assert_eq!(
            failure_text(&EN, QueryFailure::Status(6000)),
            "Position service unavailable (6000 service_not_ready)"
        );
        assert_eq!(failure_text(&ZH_CN, QueryFailure::TimedOut), "持仓查询超时");
    }

    #[test]
    fn the_mark_cell_shows_the_price_and_its_hover_the_time_alone() {
        let state = PositionsState::default();
        let e = env(&ZH_CN, Lang::ZhCn, &state);
        // A forming bar ending at 10:30: the cell has the price alone, the hover its date and time.
        let live = LiveFigures {
            price: Some(px("1710.00")),
            source: PriceSource::Live,
            forming: true,
            time_us: (NOW - 300_000_000) as i64,
            ..LiveFigures::default()
        };
        let r = row(TradeClass::Cash, live, None);
        let cell = last_cell(&e, &r);
        assert_eq!(
            (cell.text.as_str(), cell.color, cell.number, cell.hover.as_str()),
            ("1710.00", None, true, "2026/11/09 10:30")
        );
        // Stale or not, forming or not: the time alone.
        assert_eq!(
            last_hover(
                &row(
                    TradeClass::Cash,
                    LiveFigures {
                        forming: false,
                        stale: true,
                        ..live
                    },
                    None
                ),
                TZ
            ),
            "2026/11/09 10:30"
        );
        // The display time zone applies.
        assert_eq!(last_hover(&r, "UTC"), "2026/11/09 02:30");
        // A bar of another day.
        let older = LiveFigures {
            time_us: (NOW - 86_400_000_000) as i64,
            ..live
        };
        assert_eq!(last_hover(&row(TradeClass::Cash, older, None), TZ), "2026/11/08 10:35");
        // The windows keep the time after the price.
        assert_eq!(last_text(&ZH_CN, &r, NOW), "1710.00 10:30·");
        // A live bar on a held position: the bar's time, not the server's.
        let held = row(
            TradeClass::Cash,
            LiveFigures { forming: false, ..live },
            Some(snapshot()),
        );
        assert_eq!(last_hover(&held, TZ), "2026/11/09 10:30");

        // The server's mark, stale: grey, the hover has the mark's time.
        let server = LiveFigures {
            price: Some(px("1708")),
            source: PriceSource::Server,
            stale: true,
            time_us: (NOW - 60_000_000) as i64,
            ..LiveFigures::default()
        };
        let r = row(TradeClass::Cash, server, Some(snapshot()));
        let cell = last_cell(&e, &r);
        assert_eq!(
            (cell.text.as_str(), cell.color, cell.hover.as_str()),
            ("1708.00", Some(theme::HINT), "2026/11/09 10:34")
        );
        assert_eq!(last_text(&ZH_CN, &r, NOW), "1708.00 S");
        // Priced at the previous close: no time, no hover.
        let at_prev = PositionSnapshot {
            mark: None,
            mark_kind: MarkKind::None,
            mark_ts_us: 0,
            mark_stale: false,
            ..snapshot()
        };
        let prev = LiveFigures {
            price: Some(px("1700")),
            source: PriceSource::Server,
            ..LiveFigures::default()
        };
        assert_eq!(last_hover(&row(TradeClass::Cash, prev, Some(at_prev)), TZ), "");
        // No price at all.
        let r = row(TradeClass::Cash, LiveFigures::default(), None);
        assert_eq!(
            (last_cell(&e, &r).text.as_str(), last_hover(&r, TZ).as_str()),
            ("—", "")
        );
        assert_eq!(last_text(&ZH_CN, &r, NOW), "—");
        assert_eq!(
            avg_text(&ZH_CN, &held, held.position.as_ref().and_then(|p| p.avg_cost)),
            "1678.57"
        );
    }

    /// The targets row of 600519 with example 1's fills of the day: 1,000 bought for
    /// 1,705,000.00 and 200 sold for 342,400.00.
    fn todays_fills() -> TargetSnapshot {
        TargetSnapshot {
            market: Market::CnA,
            symbol: "600519".into(),
            ccy: Ccy::CNY,
            trading_day: DAY,
            side: None,
            amount: Amount::ZERO,
            rev: 0,
            set_us: 0,
            set_session_id: 0,
            source: TargetSource::None,
            prev_side: None,
            prev_amount: Amount::ZERO,
            legs_day: DAY,
            day_buy_qty: 1_000,
            day_buy_amt: amt("1705000"),
            day_sell_qty: 200,
            day_sell_amt: amt("342400"),
            note: String::new(),
        }
    }

    /// Example 1's fills of the day matched: the 200 sold at 1,712.00 take 200 of the 1,000 bought
    /// at 1,705.00; 800 bought are left.
    fn todays_matched() -> IntradayFigures {
        IntradayFigures {
            round_qty: 200,
            round_buy_amt: amt("341000"),
            round_sell_amt: amt("342400"),
            open_qty: 800,
            open_cost: amt("1364000"),
        }
    }

    /// Example 1 at a bar of 1,710.00: 2,000 held at the open (previous close 1,700.00), 1,000
    /// bought and 200 sold today with charges `fee` and `tax`, the server's figures at 1,708.00;
    /// its fills of the day matched.
    fn example_row_with(fee: &str, tax: &str) -> PositionRow {
        let (fee, tax) = (amt(fee), amt(tax));
        let figures = PnlAmounts {
            carry: amt("16000"),
            trading: amt("3800"),
            day_pnl: amt("19800"),
            fee,
            tax,
            day_net: amt("19800") - fee - tax,
            unrealized: amt("82400"),
            market_value: amt("4782400"),
            ..PnlAmounts::default()
        };
        let snap = PositionSnapshot { figures, ..snapshot() };
        let bar = LivePrice {
            close: px("1710.00"),
            prev_close: None,
            bar_end_us: NOW as i64,
            trading_day: DAY,
            is_final: false,
            fresh_until_us: 0,
            state: 1,
            received_us: NOW,
            carried: false,
        };
        PositionRow {
            target: Some(todays_fills()),
            intraday: Some(todays_matched()),
            ..row(
                TradeClass::Cash,
                live_figures(&snap, Some(&bar), NOW, false),
                Some(snap),
            )
        }
    }

    /// Example 1 without charges.
    fn example_row() -> PositionRow {
        example_row_with("0", "0")
    }

    #[test]
    fn a_position_row_has_its_figures_and_weight_right_aligned() {
        let state = PositionsState::default();
        let e = env(&ZH_CN, Lang::ZhCn, &state);
        let r = example_row();
        let orders = RowOrders {
            sell: working(200, "342400"),
            ..sides(Side::Buy, sell(1_600))
        };
        let c = cells(&e, &r, &orders, Some(42));
        let texts: Vec<&str> = c.iter().map(|c| c.text.as_str()).collect();
        // Quantity, weight, value, established cost, a zero liquidation cost (no round), mark, the
        // mark less the established cost; then to yesterday, nothing realized before today, the
        // baseline 2,000 × (1,710 − 1,700), the 800 bought unmatched, the round trip of 200, no
        // charges, trading, the PnL of the day and to date.
        assert_eq!(
            texts,
            [
                "28",
                "42%",
                "4,788,000.00",
                "1678.57",
                "0.00",
                "1710.00",
                "1.87%",
                "62,600.00",
                "0.00",
                "20,000.00",
                "4,000.00",
                "1,400.00",
                "0.00",
                "5,400.00",
                "25,400.00",
                "88,000.00",
                "—",
                "—",
                "—",
            ]
        );
        assert_eq!(c.len() + 2, columns(&ZH_CN).len(), "after the actions and the symbol");
        // No drawdown from the server: both `—`, without a hover.
        assert!(
            c[17..].iter().all(|c| c.hover.is_empty() && c.color.is_none()),
            "{:?}",
            &c[17..]
        );
        assert!(c.iter().all(|c| c.number), "every number is right-aligned");
        let up = Some(theme::PRICE_UP);
        assert_eq!(
            c[7..16].iter().map(|c| c.color).collect::<Vec<_>>(),
            [up, None, up, up, up, None, up, up, up],
            "nothing made, no colour"
        );
        // The spread favours the long position: red, its figures on hover.
        assert_eq!(
            (c[6].color, c[6].hover.as_str()),
            (up, "(1710.00 – 1678.57) ÷ 1678.57 = 1.87%")
        );
        // The P&L to date over the deposits: none without a cash answer, 88,000 ÷ 1,200,000 with one.
        let pct = pnl_pct_cell(&ZH_CN, &r, Some(amt("1200000")));
        assert_eq!(
            (pct.text.as_str(), pct.color, pct.hover.as_str()),
            ("7.33%", up, "88,000.00 ÷ 1,200,000.00 = 7.33%")
        );
        assert_eq!(
            (
                pnl_pct_cell(&ZH_CN, &r, None).text.as_str(),
                pnl_pct_cell(&ZH_CN, &r, Some(Amount::ZERO)).text.as_str()
            ),
            ("—", "—")
        );
        assert_eq!(c[0].hover, "股数 2800\n开盘数量 20\n可卖 16\n在途 买入 — / 卖出 2");
        assert_eq!(
            (c[1].hover.as_str(), c[2].hover.as_str()),
            ("", "服务器值 4,782,400.00"),
            "the weight has no hover"
        );
        assert_eq!(c[3].hover, "成交均价（不含费税） 1678.50", "no round: no start day");
        assert_eq!((c[4].hover.as_str(), c[4].color), ("", None));
        // Each formula with the row's numbers in it; realized to yesterday is the server's.
        let hovers: Vec<&str> = c[7..16].iter().map(|c| c.hover.as_str()).collect();
        assert_eq!(
            hovers,
            [
                "2000 × (1700.00 – 1668.70) = 62,600.00",
                "",
                "2000 × (1710.00 – 1700.00) = 20,000.00",
                "800 × (1710.00 – 1705.00) = 4,000.00",
                "200 × (1712.00 – 1705.00) = 1,400.00",
                "",
                "4,000.00 + 1,400.00 = 5,400.00",
                "20,000.00 + 5,400.00 = 25,400.00",
                "62,600.00 + 25,400.00 = 88,000.00",
            ]
        );
        // Without a weight the cell is empty.
        assert_eq!(cells(&e, &r, &orders, None)[1].text, "");
        assert_eq!(
            (weight_text(Some(-3)), weight_text(Some(0)), weight_text(None)),
            ("-3%".to_string(), "0%".to_string(), String::new())
        );
        // With charges: their own column, taken off in trading.
        let charged = example_row_with("51.15", "342.4");
        assert_eq!(
            day_cells(&ZH_CN, &charged).map(|c| c.text)[4..],
            ["1,400.00", "-393.55", "5,006.45", "25,006.45", "88,000.00"]
        );
        let hovers = day_cells(&ZH_CN, &charged).map(|c| c.hover);
        assert_eq!(
            hovers[4..],
            [
                "200 × (1712.00 – 1705.00) = 1,400.00",
                "– 51.15 – 342.40 = -393.55",
                "4,000.00 + 1,400.00 + (-393.55) = 5,006.45",
                "20,000.00 + 5,006.45 = 25,006.45",
                "62,993.55 + 25,006.45 = 88,000.00",
            ]
        );
        assert_eq!(day_cells(&ZH_CN, &charged)[5].color, Some(theme::PRICE_DOWN));
        // The matched fills not known (a server that predates them): today unrealized and realized
        // are empty and say why on hover; trading takes their known sum; the other figures stay.
        let unknown = PositionRow {
            intraday: None,
            ..charged.clone()
        };
        let c = cells(&e, &unknown, &orders, None);
        let texts: Vec<&str> = c[7..].iter().map(|c| c.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "62,993.55",
                "0.00",
                "20,000.00",
                "",
                "",
                "-393.55",
                "5,006.45",
                "25,006.45",
                "88,000.00",
                "—",
                "—",
                "—"
            ]
        );
        assert_eq!(
            (c[10].hover.as_str(), c[11].hover.as_str()),
            ("尚未获取当日成交数据", "尚未获取当日成交数据")
        );
        assert_eq!((c[10].color, c[11].color, c[10].number), (None, None, true));
        assert_eq!(c[13].hover, "5,400.00 + (-393.55) = 5,006.45");
        assert_eq!(
            cells(&env(&EN, Lang::En, &state), &unknown, &orders, None)[10].hover,
            "Today's fills are not known yet"
        );
        // Without charges the sum of one known amount is the figure itself: no hover.
        assert_eq!(
            day_cells(
                &ZH_CN,
                &PositionRow {
                    intraday: None,
                    ..r.clone()
                }
            )[6]
            .hover,
            ""
        );
        // Held at the open without a previous close: `—` for the baseline and the PnL of the day;
        // no formula needs them but their own, to yesterday's and to date's.
        let mut unpriced = r.clone();
        unpriced.position.as_mut().unwrap().prev_close = None;
        let c = cells(&e, &unpriced, &orders, None);
        let texts: Vec<&str> = c[7..].iter().map(|c| c.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "62,600.00",
                "0.00",
                "—",
                "4,000.00",
                "1,400.00",
                "0.00",
                "5,400.00",
                "—",
                "88,000.00",
                "—",
                "—",
                "—"
            ]
        );
        assert!([7, 9, 14, 15].iter().all(|&i| c[i].hover.is_empty()), "{c:?}");
        assert_eq!(c[13].hover, "4,000.00 + 1,400.00 = 5,400.00");
        // Nothing made: no colour.
        assert_eq!(
            (pnl_cell(Amount::ZERO).text.as_str(), pnl_cell(Amount::ZERO).color),
            ("0.00", None)
        );
        // A row without a position.
        let flat = row(TradeClass::Cash, LiveFigures::default(), None);
        assert_eq!(day_cells(&ZH_CN, &flat).map(|c| c.text), ["—"; 9]);
        let q = qty_cell(&e, &flat, &RowOrders::default());
        assert_eq!((q.text.as_str(), q.hover.as_str(), q.number), ("", "", true));
        assert_eq!(spread_cell(&ZH_CN, &flat).text, "", "no spread without a position");
        // A short position: a mark above the cost is against it (green), below it in its favour.
        let mut short = r.clone();
        short.position.as_mut().unwrap().qty = -2_800;
        let spread = spread_cell(&ZH_CN, &short);
        assert_eq!((spread.text.as_str(), spread.color), ("1.87%", Some(theme::PRICE_DOWN)));
        let mut below = r.clone();
        below.position.as_mut().unwrap().avg_cost = Some(px("1720.00"));
        assert_eq!(
            (
                spread_cell(&ZH_CN, &below).text.as_str(),
                spread_cell(&ZH_CN, &below).color
            ),
            ("-0.58%", Some(theme::PRICE_DOWN))
        );
        short.position.as_mut().unwrap().avg_cost = Some(px("1720.00"));
        assert_eq!(spread_cell(&ZH_CN, &short).color, Some(theme::PRICE_UP));
    }

    /// A long round with charges: 1,000 bought at 10.00 and 1,000 at 12.00 since
    /// `since`, then 500 sold at 13.00 with a fee of 1.63 and a stamp tax of 3.25; 1,500 left with an
    /// established cost of 11.33, a liquidation cost of (6,500.00 – 1.63 – 3.25) ÷ 500 = 12.99024.
    fn round_row(since: u32) -> PositionRow {
        let snap = PositionSnapshot {
            q_open: 0,
            qty: 1_500,
            avg_cost: Some(px("11.333333")),
            avg_px: Some(px("11.333333")),
            ..snapshot()
        };
        let round = RoundCosts {
            since_day: since,
            lc: Some(px("12.990240")),
            lc_qty: 500,
            lc_amt: amt("6500"),
            lc_fee: amt("1.63"),
            lc_tax: amt("3.25"),
            ended_lc: None,
            ended_qty: 0,
        };
        PositionRow {
            round: Some(round),
            ..row(
                TradeClass::Cash,
                LiveFigures {
                    price: Some(px("13.20")),
                    ..LiveFigures::default()
                },
                Some(snap),
            )
        }
    }

    #[test]
    fn the_established_and_liquidation_costs_show_the_round() {
        let state = PositionsState::default();
        let e = env(&ZH_CN, Lang::ZhCn, &state);
        // The running round: the established cost with the round's start day under the average
        // price without charges; the liquidation cost to cents, with the quantity closed, its
        // average price without charges and the start day on hover.
        let r = round_row(20_261_030);
        let (ec, lc) = (avg_cost_cell(&ZH_CN, &r), liq_cost_cell(&ZH_CN, &r));
        assert_eq!(
            (ec.text.as_str(), ec.hover.as_str(), ec.number),
            ("11.33", "成交均价（不含费税） 11.33\n起算日 2026-10-30", true)
        );
        assert_eq!((lc.text.as_str(), lc.color, lc.number), ("12.99", None, true));
        assert_eq!(lc.hover, "平仓 5 手 · 成交均价（不含费税） 13.00 · 起算日 2026-10-30");
        assert_eq!(
            liq_cost_cell(&EN, &r).hover,
            "Closed 5 lots · Average price without charges 13.00 · Since 2026-10-30"
        );
        // In the row, right after the established cost; the spread is still taken from the
        // established cost: (13.20 – 11.33) ÷ 11.33.
        let c = cells(&e, &r, &RowOrders::default(), Some(100));
        assert_eq!(
            [
                c[3].text.as_str(),
                c[4].text.as_str(),
                c[5].text.as_str(),
                c[6].text.as_str()
            ],
            ["11.33", "12.99", "13.20", "16.50%"]
        );
        assert_eq!(c[6].hover, "(13.20 – 11.33) ÷ 11.33 = 16.50%");
        // A position held before tracking started: no start day, `上线前持仓` instead.
        let before = round_row(0);
        assert_eq!(
            avg_cost_cell(&ZH_CN, &before).hover,
            "成交均价（不含费税） 11.33\n上线前持仓"
        );
        assert_eq!(
            liq_cost_cell(&ZH_CN, &before).hover,
            "平仓 5 手 · 成交均价（不含费税） 13.00 · 上线前持仓"
        );
        assert_eq!(
            avg_cost_cell(&EN, &before).hover,
            "Average price without charges 11.33\nHeld before tracking"
        );
        // An odd lot closed reads as lots with a decimal.
        let mut odd = round_row(20_261_030);
        odd.round.as_mut().unwrap().lc_qty = 150;
        odd.round.as_mut().unwrap().lc_amt = amt("1950");
        assert!(liq_cost_cell(&ZH_CN, &odd)
            .hover
            .starts_with("平仓 1.5 手 · 成交均价（不含费税） 13.00"));
        // A round that closed nothing yet: zero, no hover; the start day stays on the established
        // cost.
        let mut opened = round_row(20_261_030);
        opened.round = Some(RoundCosts {
            lc: None,
            lc_qty: 0,
            lc_amt: Amount::ZERO,
            lc_fee: Amount::ZERO,
            lc_tax: Amount::ZERO,
            ..opened.round.unwrap()
        });
        let lc = liq_cost_cell(&ZH_CN, &opened);
        assert_eq!((lc.text.as_str(), lc.hover.as_str()), ("0.00", ""));
        assert_eq!(
            avg_cost_cell(&ZH_CN, &opened).hover,
            "成交均价（不含费税） 11.33\n起算日 2026-10-30"
        );

        // A position that crossed zero today: 2,500 sold at 14.00 and 13.00 ended the long round at
        // 13.80, the short round of 500 started today has closed nothing; its hover names the round
        // that ended.
        let short = PositionSnapshot {
            q_open: 2_000,
            qty: -500,
            avg_cost: Some(px("14.000000")),
            avg_px: Some(px("14.000000")),
            ..snapshot()
        };
        let crossed = RoundCosts {
            since_day: DAY,
            ended_lc: Some(px("13.800000")),
            ended_qty: 2_500,
            ..RoundCosts::default()
        };
        let new_round = PositionRow {
            round: Some(crossed),
            ..row(TradeClass::Cash, LiveFigures::default(), Some(short))
        };
        let lc = liq_cost_cell(&ZH_CN, &new_round);
        assert_eq!(
            (lc.text.as_str(), lc.hover.as_str(), lc.color),
            ("0.00", "今日结束的上一轮 13.80", None)
        );
        assert_eq!(liq_cost_cell(&EN, &new_round).hover, "Previous round ended today 13.80");
        assert_eq!(
            avg_cost_cell(&ZH_CN, &new_round).hover,
            "成交均价（不含费税） 14.00\n起算日 2026-11-09"
        );
        // Once that round closes something, both show on hover.
        let mut covered = new_round.clone();
        covered.round = Some(RoundCosts {
            lc: Some(px("13.500000")),
            lc_qty: 100,
            lc_amt: amt("1350"),
            ..crossed
        });
        let lc = liq_cost_cell(&ZH_CN, &covered);
        assert_eq!(
            (lc.text.as_str(), lc.hover.as_str()),
            (
                "13.50",
                "平仓 1 手 · 成交均价（不含费税） 13.50 · 起算日 2026-11-09\n今日结束的上一轮 13.80"
            )
        );

        // A position closed today: the liquidation cost of the round that ended, grey, named as
        // today's ended round; the established cost is zero.
        let closed = PositionSnapshot {
            q_open: 2_000,
            qty: 0,
            avg_cost: None,
            avg_px: None,
            ..snapshot()
        };
        let ended = RoundCosts {
            ended_lc: Some(px("13.800000")),
            ended_qty: 2_500,
            ..RoundCosts::default()
        };
        let flat = PositionRow {
            round: Some(ended),
            ..row(TradeClass::Cash, LiveFigures::default(), Some(closed))
        };
        let lc = liq_cost_cell(&ZH_CN, &flat);
        assert_eq!(
            (lc.text.as_str(), lc.color, lc.hover.as_str()),
            ("13.80", Some(theme::HINT), "今日结束的一轮 · 平仓 25 手")
        );
        assert_eq!(liq_cost_cell(&EN, &flat).hover, "Round ended today · Closed 25 lots");
        let ec = avg_cost_cell(&ZH_CN, &flat);
        assert_eq!(
            (ec.text.as_str(), ec.hover.as_str()),
            ("0.00", "成交均价（不含费税） —")
        );
        assert_eq!(
            cells(&e, &flat, &RowOrders::default(), Some(0))[4].color,
            Some(theme::HINT)
        );

        // A server that sends no rounds: the liquidation cost is zero, the established cost has no
        // start day.
        let older = PositionRow {
            round: None,
            ..round_row(20_261_030)
        };
        let lc = liq_cost_cell(&ZH_CN, &older);
        assert_eq!((lc.text.as_str(), lc.hover.as_str()), ("0.00", ""));
        assert_eq!(avg_cost_cell(&ZH_CN, &older).hover, "成交均价（不含费税） 11.33");
        // No position: zero for both, without hover.
        let none = PositionRow {
            round: Some(ended),
            ..row(TradeClass::Cash, LiveFigures::default(), None)
        };
        let (ec, lc) = (avg_cost_cell(&ZH_CN, &none), liq_cost_cell(&ZH_CN, &none));
        assert_eq!(
            (ec.text.as_str(), ec.hover.as_str(), lc.text.as_str(), lc.hover.as_str()),
            ("0.00", "", "0.00", "")
        );
        // Units for other markets.
        let fx = PositionRow {
            market: Market::Fx,
            ..round_row(20_261_030)
        };
        assert_eq!(closed_text(&ZH_CN, &fx, 100_000), "平仓 100000");
        assert_eq!(since_text(&EN, 20_261_030), "Since 2026-10-30");
    }

    #[test]
    fn the_pnl_hovers_put_the_rows_numbers_in_the_formulas() {
        let texts = |row: &PositionRow| day_cells(&ZH_CN, row).map(|c| c.text);
        let hovers = |row: &PositionRow| day_cells(&ZH_CN, row).map(|c| c.hover);
        // The worked example: 100 of the open (cost 10.00, previous close 12.00), 100 bought at
        // 13.00 of which the 50 sold at 14.00 are a round trip, marked at 15.00.
        let worked = row_at(&WORKED, None, true);
        assert_eq!(
            texts(&worked),
            ["200.00", "0.00", "300.00", "100.00", "50.00", "0.00", "150.00", "450.00", "650.00"]
        );
        assert_eq!(
            hovers(&worked),
            [
                "100 × (12.00 – 10.00) = 200.00",
                "",
                "100 × (15.00 – 12.00) = 300.00",
                "50 × (15.00 – 13.00) = 100.00",
                "50 × (14.00 – 13.00) = 50.00",
                "",
                "100.00 + 50.00 = 150.00",
                "300.00 + 150.00 = 450.00",
                "200.00 + 450.00 = 650.00",
            ]
        );
        // 1,000.00 realized on earlier days: realized to yesterday, and in the figure to date.
        let earlier = row_at(
            &Day {
                prior: "1000",
                ..WORKED
            },
            None,
            true,
        );
        assert_eq!(
            (texts(&earlier)[1].as_str(), texts(&earlier)[8].as_str()),
            ("1,000.00", "1,650.00")
        );
        assert_eq!(hovers(&earlier)[8], "1,000.00 + 200.00 + 450.00 = 1,650.00");
        // A0010000004's 300433, all 600 of the open sold at 28.62, a bar at 28.74: the shares sold
        // are unmatched, so today unrealized; no round trip; the charges on their own.
        assert_eq!(
            hovers(&row_at(&SOLD_OUT, Some("28.74"), true)),
            [
                "600 × (29.17 – 26.91) = 1,357.86",
                "",
                "600 × (28.74 – 29.17) = -258.00",
                "-600 × (28.74 – 28.62) = -72.00",
                "",
                "– 4.30 – 8.60 = -12.90",
                "-72.00 + (-12.90) = -84.90",
                "-258.00 + (-84.90) = -342.90",
                "1,357.86 + (-342.90) = 1,014.96",
            ]
        );
        // A short day: 200 short at the open (sold at 21.00, previous close 20.00), 150 bought at
        // 19.00 and then 100 sold at 21.00, a bar at 18.00.
        let short = Day {
            q_open: -200,
            prev: "20",
            open_cost: "-4200",
            buys: &[(150, "19")],
            sells: &[(100, "21")],
            realized: "300",
            mark: "19",
            ..BASE
        };
        assert_eq!(
            hovers(&row_at(&short, Some("18"), true)),
            [
                "-200 × (20.00 – 21.00) = 200.00",
                "",
                "-200 × (18.00 – 20.00) = 400.00",
                "50 × (18.00 – 19.00) = -50.00",
                "100 × (21.00 – 19.00) = 200.00",
                "",
                "-50.00 + 200.00 = 150.00",
                "400.00 + 150.00 = 550.00",
                "200.00 + 550.00 = 750.00",
            ]
        );
        // 100 bought at 10.20, then 300 sold at 11.00, marked at 10.50: 100 matched, 200 sold left.
        let turned = Day {
            q_open: 100,
            prev: "10",
            open_cost: "950",
            buys: &[(100, "10.2")],
            sells: &[(300, "11")],
            realized: "230",
            mark: "10.5",
            ..BASE
        };
        assert_eq!(
            hovers(&row_at(&turned, None, true))[3..5],
            ["-200 × (10.50 – 11.00) = 100.00", "100 × (11.00 – 10.20) = 80.00"]
        );
        // 300 bought at 9.00, then 100 sold at 10.20, with a fee.
        let back = Day {
            q_open: -100,
            prev: "10",
            open_cost: "-1050",
            sells: &[(100, "10.2")],
            buys: &[(300, "9")],
            fee: "3",
            realized: "267",
            mark: "9.5",
            ..BASE
        };
        assert_eq!(
            hovers(&row_at(&back, None, true))[3..7],
            [
                "200 × (9.50 – 9.00) = 100.00",
                "100 × (10.20 – 9.00) = 120.00",
                "– 3.00 = -3.00",
                "100.00 + 120.00 + (-3.00) = 217.00",
            ]
        );
        // A round trip from flat with charges: nothing at the open, nothing left; the PnL of the day
        // and to date are trading alone, so they have no hover.
        let round = Day {
            buys: &[(100, "10")],
            sells: &[(100, "11")],
            fee: "5",
            tax: "1.1",
            realized: "93.9",
            ..BASE
        };
        assert_eq!(
            hovers(&row_at(&round, None, true)),
            [
                "",
                "",
                "",
                "",
                "100 × (11.00 – 10.00) = 100.00",
                "– 5.00 – 1.10 = -6.10",
                "100.00 + (-6.10) = 93.90",
                "",
                "",
            ]
        );
        // Charges alone: trading is them, so it has no hover.
        let charged = Day {
            fee: "5",
            tax: "1",
            realized: "-6",
            ..BASE
        };
        assert_eq!(
            hovers(&row_at(&charged, None, true))[4..7],
            ["", "– 5.00 – 1.00 = -6.00", ""]
        );
        // Sums: a negative amount after an operator in parentheses, zeros left out.
        assert_eq!(
            sum_hover(
                &[
                    (true, amt("-50")),
                    (true, amt("20")),
                    (false, amt("-1")),
                    (false, Amount::ZERO)
                ],
                amt("-29")
            ),
            "-50.00 + 20.00 – (-1.00) = -29.00"
        );
        assert_eq!(sum_hover(&[(false, amt("-1"))], amt("1")), "– (-1.00) = 1.00");
        assert_eq!(
            (
                sum_hover(&[(true, amt("7"))], amt("7")),
                sum_hover(&[(true, Amount::ZERO)], Amount::ZERO)
            ),
            (String::new(), String::new())
        );
    }

    #[test]
    fn symbols_carry_their_name_and_margin_class() {
        let live = LiveFigures::default();
        let none = &NO_INSTRUMENTS;
        assert_eq!(symbol_text(&ZH_CN, none, &row(TradeClass::Cash, live, None)), "600519");
        assert_eq!(
            symbol_text(&ZH_CN, none, &row(TradeClass::MarginBuy, live, None)),
            "600519 融资"
        );
        assert_eq!(
            symbol_text(&ZH_CN, none, &row(TradeClass::ShortSell, live, None)),
            "600519 融券"
        );
        // With the instrument master: `名称 (代码)`, the class after it; a symbol it does not list
        // and an FX symbol keep the code alone.
        let book = crate::model::instruments::tests::book(
            20_261_112,
            1,
            (20_261_112, kunlun_client::DayStatus::Ready),
            crate::model::instruments::tests::items(),
        );
        assert_eq!(
            symbol_text(&ZH_CN, &book, &row(TradeClass::Cash, live, None)),
            "贵州茅台 (600519)"
        );
        assert_eq!(
            symbol_text(&ZH_CN, &book, &row(TradeClass::MarginBuy, live, None)),
            "贵州茅台 (600519) 融资"
        );
        assert_eq!(
            symbol_text(&EN, &book, &row(TradeClass::ShortSell, live, None)),
            "贵州茅台 (600519) short"
        );
        let unlisted = PositionRow {
            symbol: "601111".into(),
            ..row(TradeClass::Cash, live, None)
        };
        assert_eq!(symbol_text(&ZH_CN, &book, &unlisted), "601111");
        let fx = PositionRow {
            market: Market::Fx,
            symbol: "EURUSD".into(),
            ..row(TradeClass::Cash, live, None)
        };
        assert_eq!(symbol_text(&ZH_CN, &book, &fx), "EURUSD");
        assert_eq!(
            symbol_hover(&ZH_CN, Lang::ZhCn, &row(TradeClass::Cash, live, None)),
            format!("{} · CNY · 普通", Market::CnA.describe(Lang::ZhCn))
        );
    }

    #[test]
    fn quantities_are_signed_lots_for_a_shares() {
        let mut snap_row = row(TradeClass::Cash, LiveFigures::default(), None);
        assert_eq!(snap_row.qty_text(), "0");
        assert_eq!(
            qty_hover(
                &ZH_CN,
                Lang::ZhCn,
                &snap_row,
                (&working(200, "342000"), &Working::default()),
                sell(0)
            ),
            "股数 0\n开盘数量 0\n可卖 0\n在途 买入 2 / 卖出 —"
        );
        // 2,800 held, 2,000 at the open, 200 sold today, 200 working on the sell side.
        let mut held = snap_row.clone();
        held.position = Some(PositionSnapshot {
            avg_cost: None,
            avg_px: None,
            mark: None,
            mark_kind: MarkKind::None,
            mark_ts_us: 0,
            mark_stale: false,
            prev_close: None,
            ..snapshot()
        });
        let cap = sell_cap(held.qty(), held.q_open(), Some(200), 200);
        assert_eq!(cap, 1_600);
        assert_eq!(
            qty_hover(
                &ZH_CN,
                Lang::ZhCn,
                &held,
                (&Working::default(), &working(200, "342400")),
                sell(cap)
            ),
            "股数 2800\n开盘数量 20\n可卖 16\n在途 买入 — / 卖出 2"
        );
        // 350 short: what may be bought back, in whole lots.
        let mut short = held.clone();
        short.position = Some(PositionSnapshot {
            q_open: -350,
            qty: -350,
            ..snapshot()
        });
        assert_eq!(short.qty_text(), "-3.5");
        assert_eq!(
            qty_hover(
                &EN,
                Lang::En,
                &short,
                (&Working::default(), &Working::default()),
                cover(300, 50)
            ),
            "Shares -350\nAt the open -3.5\nTo buy back 3\nWorking Buy — / Sell —"
        );
        snap_row.market = Market::Fx;
        assert_eq!(
            qty_hover(
                &EN,
                Lang::En,
                &snap_row,
                (&Working::default(), &Working::default()),
                None
            ),
            "At the open 0\nWorking Buy — / Sell —"
        );
    }

    #[test]
    fn the_row_buttons_name_their_action_and_say_why_they_are_off() {
        let z = &ZH_CN;
        let cash = row(TradeClass::Cash, LiveFigures::default(), None);
        let on = Flags {
            active: true,
            served: true,
            dialog_open: false,
            ticket_open: false,
        };
        let long = sides(Side::Buy, sell(100));
        let b = buttons(z, on, &cash, &long);
        assert_eq!(
            b.map(|b| b.action),
            [RowAction::Target, RowAction::Open, RowAction::Close]
        );
        assert_eq!(b.map(|b| b.label), ["计", "建", "平"]);
        assert_eq!(
            b.map(|b| b.hover),
            [
                "设置或修改目标",
                "建仓：买入，限价，当日有效",
                "平仓：卖出，限价，当日有效"
            ]
        );
        assert_eq!(b.map(|b| b.block), [None, None, None]);
        assert_eq!(
            buttons(&EN, on, &cash, &long).map(|b| b.label),
            ["Target", "Open", "Close"]
        );
        // Nothing to sell, a window open, logged out.
        assert_eq!(
            buttons(z, on, &cash, &sides(Side::Buy, sell(0))).map(|b| b.block),
            [None, None, Some("无可卖持仓")]
        );
        assert_eq!(
            buttons(
                z,
                Flags {
                    dialog_open: true,
                    ticket_open: true,
                    ..on
                },
                &cash,
                &long
            )
            .map(|b| b.block),
            [Some("目标窗口已打开"), Some("下单窗口已打开"), Some("下单窗口已打开"),]
        );
        assert_eq!(
            buttons(z, Flags::default(), &cash, &long).map(|b| b.block),
            [Some("未登录"); 3]
        );
    }

    #[test]
    fn the_order_buttons_follow_the_rows_direction() {
        let z = &ZH_CN;
        let state = PositionsState::default();
        let e = env(z, Lang::ZhCn, &state);
        // 300 short (3 lots), nothing working: 建 sells more, 平 buys the 3 lots back.
        let short = row(
            TradeClass::Cash,
            LiveFigures::default(),
            Some(PositionSnapshot {
                q_open: -300,
                qty: -300,
                ..snapshot()
            }),
        );
        let orders = e.orders(&short);
        assert_eq!((orders.open, orders.close), (Some(Side::Sell), cover(300, 0)));
        let b = buttons(z, e.flags, &short, &orders);
        assert_eq!(
            b.map(|b| b.hover),
            [
                "设置或修改目标",
                "建仓：卖出，增加空头持仓，限价，当日有效",
                "平仓：买入，买回空头持仓，限价，当日有效"
            ]
        );
        assert_eq!(
            b.map(|b| b.block),
            [None, None, None],
            "平 is on although nothing can be sold"
        );
        assert_eq!(
            qty_cell(&e, &short, &orders).hover,
            "股数 -300\n开盘数量 -3\n可买回 3\n在途 买入 — / 卖出 —"
        );
        let en = buttons(&EN, e.flags, &short, &orders).map(|b| b.hover);
        assert_eq!(
            (en[1], en[2]),
            (
                "Open: sell to add to the short position with a limit order for the day",
                "Close: buy back the short position with a limit order for the day",
            )
        );
        // 平 is off only when no whole lot is left: the working buys cover it, or an odd lot is all
        // that is left.
        assert_eq!(
            buttons(z, e.flags, &short, &sides(Side::Sell, cover(0, 0)))[2].block,
            Some("在途买单已覆盖空头持仓")
        );
        assert_eq!(
            buttons(z, e.flags, &short, &sides(Side::Sell, cover(0, 50)))[2].block,
            Some("剩余空头不足一手，无法按手买回")
        );
        // 350 short with 100 working buys: 2 lots, an odd lot of 50.
        assert_eq!(
            close_cap(Side::Buy, -350, -350, None, (100, 0)),
            CloseCap {
                side: Side::Buy,
                shares: 200,
                odd_lot: 50,
                bought_today: false
            }
        );

        // A long row is unchanged: 建 buys, 平 sells the T+1 sellable shares.
        let long = row(TradeClass::Cash, LiveFigures::default(), Some(snapshot()));
        let orders = e.orders(&long);
        assert_eq!(
            (orders.open, orders.close.map(|c| c.side)),
            (Some(Side::Buy), Some(Side::Sell))
        );
        assert_eq!(
            buttons(z, e.flags, &long, &orders).map(|b| b.hover)[1],
            "建仓：买入，限价，当日有效"
        );

        // A flat row of the plan tab: 建 takes its target's side, else buys; 平 has nothing to sell.
        let target = |side: Option<Side>| TargetSnapshot {
            market: Market::CnA,
            symbol: "600519".into(),
            ccy: Ccy::CNY,
            trading_day: DAY,
            side,
            amount: amt("500000"),
            rev: 1,
            set_us: 0,
            set_session_id: 0,
            source: TargetSource::Client,
            prev_side: None,
            prev_amount: Amount::ZERO,
            legs_day: DAY,
            day_buy_qty: 0,
            day_buy_amt: Amount::ZERO,
            day_sell_qty: 0,
            day_sell_amt: Amount::ZERO,
            note: String::new(),
        };
        let mut flat = row(TradeClass::Cash, LiveFigures::default(), None);
        for (side, open, hover) in [
            (Some(Side::Sell), Side::Sell, "建仓：卖出，建立空头持仓，限价，当日有效"),
            (Some(Side::Buy), Side::Buy, "建仓：买入，限价，当日有效"),
            (None, Side::Buy, "建仓：买入，限价，当日有效"),
        ] {
            flat.target = Some(target(side));
            let orders = e.orders(&flat);
            assert_eq!(
                (orders.open, orders.close.map(|c| (c.side, c.shares))),
                (Some(open), Some((Side::Sell, 0))),
                "{side:?}"
            );
            let b = buttons(z, e.flags, &flat, &orders);
            assert_eq!(
                (b[1].hover, b[1].block, b[2].block),
                (hover, None, Some("无可卖持仓")),
                "{side:?}"
            );
        }
        // Not an A-share cash row: no order windows.
        let margin = row(
            TradeClass::ShortSell,
            LiveFigures::default(),
            Some(PositionSnapshot {
                trade_class: TradeClass::ShortSell,
                q_open: -300,
                qty: -300,
                ..snapshot()
            }),
        );
        let orders = e.orders(&margin);
        assert_eq!((orders.open, orders.close), (None, None));
        assert_eq!(
            buttons(z, e.flags, &margin, &orders).map(|b| b.block)[1..],
            [Some("仅支持 A 股普通持仓"); 2]
        );
    }

    #[test]
    fn disabled_buttons_say_why() {
        let z = &ZH_CN;
        let cash = row(TradeClass::Cash, LiveFigures::default(), None);
        let margin = row(TradeClass::MarginBuy, LiveFigures::default(), None);
        let mut fx = cash.clone();
        fx.market = Market::Fx;
        // The target button.
        assert_eq!(target_block(z, true, &cash, true, false), None);
        assert_eq!(target_block(z, false, &cash, true, false), Some("未登录"));
        assert_eq!(target_block(z, true, &margin, true, false), Some("仅支持 A 股普通持仓"));
        assert_eq!(target_block(z, true, &fx, true, false), Some("仅支持 A 股普通持仓"));
        assert_eq!(target_block(z, true, &cash, false, false), Some("服务器未提供目标功能"));
        assert_eq!(target_block(z, true, &cash, true, true), Some("目标窗口已打开"));
        // The order buttons: a close needs something to take.
        assert_eq!(order_block(z, true, &cash, TicketKind::Open, sell(0), false), None);
        assert_eq!(order_block(z, true, &cash, TicketKind::Close, sell(100), false), None);
        assert_eq!(
            order_block(z, true, &cash, TicketKind::Close, sell(0), false),
            Some("无可卖持仓")
        );
        // Every share bought today: T+1 says why.
        let today = Some(CloseCap {
            side: Side::Sell,
            shares: 0,
            odd_lot: 0,
            bought_today: true,
        });
        assert_eq!(
            order_block(z, true, &cash, TicketKind::Close, today, false),
            Some("今日买入，T+1 次日可卖")
        );
        assert_eq!(
            nothing_to_close(&EN, today),
            "Bought today: sellable from the next trading day (T+1)"
        );
        assert_eq!(
            order_block(z, true, &cash, TicketKind::Close, cover(100, 0), false),
            None
        );
        assert_eq!(
            order_block(z, true, &cash, TicketKind::Close, cover(0, 0), false),
            Some("在途买单已覆盖空头持仓")
        );
        assert_eq!(
            order_block(z, true, &margin, TicketKind::Open, None, false),
            Some("仅支持 A 股普通持仓")
        );
        assert_eq!(
            order_block(z, true, &cash, TicketKind::Open, sell(0), true),
            Some("下单窗口已打开")
        );
        assert_eq!(
            order_block(&EN, false, &cash, TicketKind::Close, sell(100), false),
            Some("Not logged in")
        );
        assert_eq!(
            nothing_to_close(&EN, cover(0, 50)),
            "Less than a lot is left short: it cannot be bought back in lots"
        );
        assert_eq!(nothing_to_close(&EN, None), "Nothing to sell");
    }

    #[test]
    fn working_orders_name_their_side() {
        assert_eq!(
            working_text(&ZH_CN, Lang::ZhCn, Side::Buy, &working(200, "342000")),
            "买入 2 手 342,000.00"
        );
        assert_eq!(working_text(&EN, Lang::En, Side::Sell, &Working::default()), "Sell —");
    }
}
