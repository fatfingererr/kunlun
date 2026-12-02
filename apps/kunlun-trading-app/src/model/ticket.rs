//! The order windows of the positions and plan tabs: the open window (建仓) adds to a position, the
//! close window (平仓) reduces it, each on the side of the position's direction. Each one has a
//! limit price and three linked inputs (amount, lots, percentage of a base), caps a close at what it
//! may take and checks a buy against the available cash.
//!
//! # Side
//!
//! The side is fixed when the window opens ([`TicketKind::side_for`]):
//!
//! | Position | Open window | Close window |
//! |---|---|---|
//! | long | buys | sells |
//! | short (a negative quantity) | sells, adding to the short | buys it back |
//! | flat | the side of the symbol's active target, else buys | sells (nothing to sell) |
//!
//! An open window that sells opens or adds to a short position: no sellable cap applies to it.
//!
//! # Base of the percentage
//!
//! `A` is the amount of the symbol's target, `traded` the day's trades signed by the target's side
//! and `working` the working orders of the window's side ([`super::targets`]):
//!
//! | Window | Target of the symbol | Base `B` | `*` |
//! |---|---|---|---|
//! | any | of the window's side | the gap `max(0, A − traded − working orders of the side)` | orders of the side working |
//! | close, sell | buy, none, or targets not known | sellable shares × price | sells working |
//! | close, buy back | sell, none, or targets not known | shares to buy back × price | buys working |
//! | open | of the other side, none, or targets not known | none: the percentage is off | — |
//!
//! A base of zero turns the percentage off as well (the target is reached counting its working
//! orders). Working orders of the other side never enter the base; they are only shown.
//!
//! # Linked inputs
//!
//! The field edited last drives the order ([`Driver`]) and keeps the text typed; the other two
//! show the order that goes out:
//!
//! | Driver | Shares |
//! |---|---|
//! | amount `a` | `ceil(a ÷ (price × 100))` lots |
//! | lots | as typed: whole lots, or for a sell exactly the sellable quantity (`1.5`) |
//! | percentage `x` | `ceil(floor_cents(B × x) ÷ (price × 100))` lots |
//!
//! A close never exceeds what it may take ([`CloseCap`]): more is cut to it, a sell's odd lot
//! included. The order amount is `price × shares`; the line under the fields shows it with its
//! share of the base (`*` when the base counts working orders, the warning colour above 100%) and
//! of the account's equity (no `*`). A price, working orders or a target that change while the
//! window is open recompute the order from the driving text, which stays as typed. Emptying the
//! driving field empties the other two. A limit price that is not valid shows `—` in the fields
//! that follow it.
//!
//! # Sellable quantity
//!
//! `max(0, min(qty, q_open − sold today) − working sells)`: shares bought today are sold on the next
//! trading day at the earliest, and `q_open` includes the day's transfers in. Without the targets
//! answer, which carries the shares sold today, the cap is `max(0, qty − working sells)` and cannot
//! be confirmed. While the target day has not begun (the evening before it) the day's totals are
//! zero, so the cap is `min(qty, q_open) − working sells`, never more than the next trading day
//! allows, when an order sent now is released.
//!
//! # Buying back
//!
//! The close window of a short position buys at most `floor((|qty| − working buys) ÷ 100) × 100`
//! shares ([`cover_cap`]): A-share buys go in whole lots, so an odd lot of the short is left over
//! ([`cover_odd_lot`]) and named. No T+1 rule applies to a buy; the cash check does.
//!
//! # Cash
//!
//! A buy above the available cash is flagged and still goes out. The available cash is the CNY
//! recallable cash of the cash answer, and that less the buy orders the position service does not
//! know yet ([`super::working::unreported_buys`]); the second one decides. Without the cash answer
//! nothing is checked, and a sell never is.
//!
//! # Risk control
//!
//! An order beyond what the latest risk plan of today allows is flagged and still goes out
//! ([`risk_warnings`]); the account service decides. The figures are the plan's
//! ([`super::risk::TicketRisk`]); without a current plan, or while the market's risk control is
//! off, nothing is checked:
//!
//! | Order | Flagged when | Warning |
//! |---|---|---|
//! | buy | its amount is above what is left of the day's limit | [`RiskWarning::DayLimit`] |
//! | buy | its shares are above what may still be bought ([`kunlun_client::RiskPlanSymbol::buyable`]) | [`RiskWarning::AboveUpper`] |
//! | sell | its shares are above what the lower level leaves ([`super::risk::sellable_by_level`]) | [`RiskWarning::BelowLower`] |
//! | sell | its shares are above what the market's own rule lets the account sell | [`RiskWarning::NotSellable`] |
//!
//! A market in shadow mode is checked the same way and said so: the server refuses nothing then.
//!
//! # Off-hours queue
//!
//! [`queue_window_by_clock`] tells when an order of the window goes to the account service's
//! off-hours queue rather than straight to the market.

use chrono::{Datelike, NaiveTime, Weekday};
use kunlun_client::{
    utc_to_market_local, Amount, CashSnapshot, Ccy, Market, MarketState, NewOrderRequest, Price, Side, TargetSnapshot,
    TimeInForce,
};

use super::input::{cna_price, parse_price, FieldError};
use super::lots::{format_lots, parse_lots, SHARES_PER_LOT};
use super::money::{grouped, parse_grouped};
use super::risk::{sellable_by_level, TicketRisk};
use super::targets::{lot_value, pct_text, ratio_bp, target_lots, with_star, Legs, TargetFigures, NO_VALUE};
use super::working::{same_and_opposite, Working};

/// Percentages of the shortcut buttons.
pub const SHORTCUTS: [u32; 5] = [0, 20, 50, 80, 100];

/// Largest percentage the percentage field takes, in basis points (999.99%).
pub const MAX_PCT_BP: u32 = 99_999;

/// Basis points in 100%.
const WHOLE_BP: i64 = 10_000;

// ========== Sellable quantity and cash ==========

/// Shares that may be sold: `max(0, min(qty, q_open − sold) − working)` with `sold` the shares sold
/// today, or `max(0, qty − working)` without it (`None`).
pub fn sell_cap(qty: i64, q_open: i64, sold: Option<i64>, working: u64) -> u64 {
    let held = match sold {
        Some(sold) => qty.min(q_open.saturating_sub(sold)),
        None => qty,
    };
    u64::try_from(held).unwrap_or(0).saturating_sub(working)
}

/// `shares` cut to the close window's `cap` (a sell's odd lot included); the open window's order
/// (`None`) is not cut.
pub fn clamp_close(shares: u64, cap: Option<u64>) -> u64 {
    cap.map_or(shares, |c| shares.min(c))
}

/// Shares short in a position of `qty` shares: `|qty|` when it is negative, else zero.
fn short_shares(qty: i64) -> u64 {
    if qty < 0 {
        qty.unsigned_abs()
    } else {
        0
    }
}

/// Shares a buy may take back of a position of `qty` shares with `working` shares of buy orders
/// working: the short position less the working buys, cut to whole lots; zero unless short.
pub fn cover_cap(qty: i64, working: u64) -> u64 {
    let left = short_shares(qty).saturating_sub(working);
    left - left % SHARES_PER_LOT
}

/// Shares of a short position of `qty` shares that [`cover_cap`] leaves after the `working` buys:
/// an odd lot, which whole lots cannot buy back.
pub fn cover_odd_lot(qty: i64, working: u64) -> u64 {
    short_shares(qty).saturating_sub(working) % SHARES_PER_LOT
}

/// What the close window of a position may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloseCap {
    /// Side of the close: a sell of a long position, a buy back of a short one
    pub side: Side,
    /// Most shares of the order: the sellable shares of a sell (an odd lot included), whole lots of
    /// a buy back
    pub shares: u64,
    /// Shares of the short a buy back leaves as an odd lot; zero for a sell
    pub odd_lot: u64,
    /// A long position none of whose shares may be sold today (T+1): every share left was bought
    /// today; false for a buy back, or while the shares sold today are not known
    pub bought_today: bool,
}

/// The close on `side` of a position of `qty` shares, `q_open` at the open and `sold` today (`None`
/// while not known), with `buy` and `sell` shares of working orders: [`sell_cap`] for a sell,
/// [`cover_cap`] for a buy.
pub fn close_cap(side: Side, qty: i64, q_open: i64, sold: Option<i64>, (buy, sell): (u64, u64)) -> CloseCap {
    if side == Side::Buy {
        CloseCap {
            side,
            shares: cover_cap(qty, buy),
            odd_lot: cover_odd_lot(qty, buy),
            bought_today: false,
        }
    } else {
        let bought_today = qty > 0 && sold.is_some_and(|sold| q_open.saturating_sub(sold) <= 0);
        CloseCap {
            side,
            shares: sell_cap(qty, q_open, sold, sell),
            odd_lot: 0,
            bought_today,
        }
    }
}

/// The cash a buy may use: the recallable cash of the CNY row `cash`, and that less `unreported`
/// buy orders (never below zero); `None` without the CNY row.
pub fn available(cash: Option<&CashSnapshot>, unreported: Amount) -> Option<(Amount, Amount)> {
    let avail = cash.filter(|c| c.ccy == Ccy::CNY)?.recallable;
    Some((avail, (avail - unreported).max(Amount::ZERO)))
}

/// A buy above the available cash; it never blocks the order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CashWarning {
    /// Recallable cash
    pub avail: Amount,
    /// Recallable cash less the buy orders the position service does not know yet
    pub avail_safe: Amount,
}

impl CashWarning {
    /// Whether unreported buy orders lowered the cash, so both figures are named.
    pub fn reduced(&self) -> bool {
        self.avail_safe != self.avail
    }
}

/// The warning of an order of `side` for `amount` with the `available` cash ([`available`]): a buy
/// above the cash less the unreported buys.
pub fn cash_warning(side: Side, amount: Amount, available: Option<(Amount, Amount)>) -> Option<CashWarning> {
    let (avail, avail_safe) = available?;
    (side == Side::Buy && amount > avail_safe).then_some(CashWarning { avail, avail_safe })
}

/// An order beyond what the latest risk plan allows; it never blocks the order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiskWarning {
    /// A buy above what is left of the day's limit
    DayLimit {
        /// What is left of the limit (may be below zero)
        remaining: Amount,
    },
    /// A buy above what may still be bought by the upper level
    AboveUpper {
        /// What may still be bought
        buyable: i64,
    },
    /// A sell above what the lower level leaves
    BelowLower {
        /// What may still be sold by the lower level
        by_level: i64,
    },
    /// A sell above what the market's own rule lets the account sell (A-shares: T+1)
    NotSellable {
        /// What that rule still lets the account sell
        sellable: i64,
    },
}

/// The warnings of an order of `side` for `shares` worth `amount` against `risk` (see the module
/// documentation), in the order the account service checks: the day's limit, the levels, what is
/// sellable.
pub fn risk_warnings(side: Side, shares: u64, amount: Amount, risk: Option<&TicketRisk>) -> Vec<RiskWarning> {
    let Some(risk) = risk else {
        return Vec::new();
    };
    let shares = i64::try_from(shares).unwrap_or(i64::MAX);
    let mut out = Vec::new();
    match side {
        Side::Buy => {
            if let Some(remaining) = risk.remaining.filter(|r| amount > *r) {
                out.push(RiskWarning::DayLimit { remaining });
            }
            if let Some(buyable) = risk.symbol.as_ref().map(|s| s.buyable()).filter(|b| shares > *b) {
                out.push(RiskWarning::AboveUpper { buyable });
            }
        }
        Side::Sell => {
            if let Some(by_level) = risk.symbol.as_ref().map(sellable_by_level).filter(|b| shares > *b) {
                out.push(RiskWarning::BelowLower { by_level });
            }
            if let Some(sellable) = risk
                .symbol
                .as_ref()
                .and_then(|s| s.sellable)
                .map(|s| s.max(0))
                .filter(|s| shares > *s)
            {
                out.push(RiskWarning::NotSellable { sellable });
            }
        }
    }
    out
}

// ========== Field parsing ==========

/// Whether `t` is one or more ASCII digits.
fn digits(t: &str) -> bool {
    !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit())
}

/// Hundredths of a decimal with at most two decimals (`12.5` is 1250); `None` for anything else.
fn hundredths(s: &str) -> Option<u64> {
    let (whole, frac) = match s.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (s, None),
    };
    if !digits(whole) || whole.len() > 18 {
        return None;
    }
    let mut out = whole.parse::<u64>().ok()?.checked_mul(100)?;
    if let Some(f) = frac {
        if f.len() > 2 || !digits(f) {
            return None;
        }
        let v: u64 = f.parse().ok()?;
        out = out.checked_add(if f.len() == 1 { v * 10 } else { v })?;
    }
    Some(out)
}

/// Parses a percentage from 0 to 999.99 with at most two decimals, with or without a trailing `%`
/// (`50`, `50%`, `12.5`), into basis points.
pub fn parse_pct(s: &str) -> Option<u32> {
    let s = s.trim();
    let s = s.strip_suffix('%').unwrap_or(s).trim_end();
    hundredths(s)
        .and_then(|bp| u32::try_from(bp).ok())
        .filter(|&bp| bp <= MAX_PCT_BP)
}

/// Parses a quantity in lots into shares: a positive whole number of lots, or for a sell (`cap`)
/// a decimal number of lots equal to the sellable shares (`1.5` when 150 shares may be sold).
pub fn parse_ticket_lots(s: &str, cap: Option<u64>) -> Result<u64, FieldError> {
    match parse_lots(s) {
        Err(FieldError::Lots) => match (cap, hundredths(s.trim())) {
            (Some(c), Some(shares)) if c > 0 && shares == c => Ok(c),
            _ => Err(FieldError::Lots),
        },
        other => other,
    }
}

/// Parses an amount field ([`parse_grouped`]): an empty field is required, zero or below is not
/// positive, any other text not a valid number.
pub fn parse_amount(s: &str) -> Result<Amount, FieldError> {
    if s.trim().is_empty() {
        return Err(FieldError::Required);
    }
    parse_grouped(s).ok_or_else(|| {
        let plain: String = s.trim().chars().filter(|&c| c != ',').collect();
        match plain.parse::<Amount>() {
            Ok(a) if !a.is_positive() => FieldError::NotPositive,
            _ => FieldError::Price,
        }
    })
}

/// The percentage field's text of `bp`: `52.22`.
fn pct_field(bp: i64) -> String {
    pct_text(bp).trim_end_matches('%').to_string()
}

/// `price × shares`.
fn value_of(price: Price, shares: u64) -> Amount {
    Amount::per_unit(&price).saturating_mul_qty(i64::try_from(shares).unwrap_or(i64::MAX))
}

// ========== Order window ==========

/// Which order window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TicketKind {
    /// Open or add to a position: buys a long one, sells a short one
    Open,
    /// Reduce or close a position: sells a long one, buys back a short one
    Close,
}

impl TicketKind {
    /// Side of the window's orders for a position of `qty` shares whose symbol has an active target
    /// of the side `target`, if any: the open window buys a long position and sells a short one,
    /// and without a position takes the target's side, else buys; the close window sells, or buys
    /// back a short position.
    pub fn side_for(self, qty: i64, target: Option<Side>) -> Side {
        match self {
            TicketKind::Open if qty > 0 => Side::Buy,
            TicketKind::Open if qty < 0 => Side::Sell,
            TicketKind::Open => target.unwrap_or(Side::Buy),
            TicketKind::Close if qty < 0 => Side::Buy,
            TicketKind::Close => Side::Sell,
        }
    }
}

/// What an order of a window does to a short position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortMove {
    /// An open window's sell without a position: opens a short position
    Open,
    /// An open window's sell of a short position: adds to it
    Add,
    /// A close window's buy: buys the short position back
    Cover,
}

/// What the window reads from the rest of the application, every frame.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TicketInputs {
    /// Latest price of the symbol (the price of its positions row)
    pub latest: Option<Price>,
    /// The price the target's quantity is worked out at: the plan's previous close
    /// ([`super::plan_price`])
    pub plan: Option<Price>,
    /// Working buy orders of the symbol ([`super::working::both_sides`])
    pub buy: Working,
    /// Working sell orders of the symbol
    pub sell: Working,
    /// Whether the targets answer is in (the position service offers targets)
    pub targets_known: bool,
    /// The symbol's row of the targets answer: its target, if any, and the day's totals
    pub target: Option<TargetSnapshot>,
    /// Quantity of the symbol's A-share cash position
    pub qty: i64,
    /// Quantity of that position at the start of the trading day
    pub q_open: i64,
    /// The account's equity ([`super::positions::equity`])
    pub equity: Option<Amount>,
    /// CNY row of the cash answer; `None` without a usable answer
    pub cash: Option<CashSnapshot>,
    /// Buy orders the position service does not know yet ([`super::working::unreported_buys`])
    pub unreported_buys: Amount,
    /// What the latest risk plan of today allows the symbol; `None` without one, or while the
    /// market's risk control is off
    pub risk: Option<TicketRisk>,
}

impl TicketInputs {
    /// Shares sold today by the targets answer; `None` without the answer.
    fn sold_today(&self) -> Option<i64> {
        self.targets_known
            .then(|| self.target.as_ref().map_or(0, |t| t.day_sell_qty))
    }

    /// The sellable shares ([`sell_cap`]); zero turns the close window of a sell off.
    #[cfg(test)]
    pub fn sell_cap(&self) -> u64 {
        sell_cap(self.qty, self.q_open, self.sold_today(), self.sell.shares)
    }

    /// What the close window on `side` may take ([`close_cap`]); no share turns it off.
    pub fn close_cap(&self, side: Side) -> CloseCap {
        close_cap(
            side,
            self.qty,
            self.q_open,
            self.sold_today(),
            (self.buy.shares, self.sell.shares),
        )
    }

    /// The symbol's active target, when the targets answer is in.
    fn active_target(&self) -> Option<&TargetSnapshot> {
        self.target.as_ref().filter(|t| self.targets_known && t.has_target())
    }
}

/// The field edited last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Driver {
    /// Nothing typed
    None,
    /// Amount
    Amount,
    /// Quantity in lots
    Qty,
    /// Percentage of the base
    Pct,
}

/// Why the driving field cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputError {
    /// The amount or the quantity, as the order form says it
    Field(FieldError),
    /// Not a percentage from 0 to 999.99 with at most two decimals
    Percent,
}

/// Why the percentage field and its shortcuts are off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PctOff {
    /// An open window that buys without a buy target
    NoBuyTarget,
    /// An open window that sells without a sell target
    NoSellTarget,
    /// An open window without the targets answer
    NoTargets,
    /// The gap is zero or less counting the working orders
    TargetReached,
}

/// Why the confirm button is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocked {
    /// Nothing may be sold
    NothingToSell,
    /// No whole lot of the short position is left to buy back
    NothingToCover,
    /// The price cannot be used
    Price(FieldError),
    /// Nothing typed
    Empty,
    /// The driving field cannot be used
    Input(InputError),
    /// A percentage without a base
    NoBase,
    /// The order is for no share
    Zero,
}

/// Everything the window shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketView {
    /// Side of the order
    pub side: Side,
    /// Figures of the symbol's active target at the plan's previous close
    pub target: Option<TargetFigures>,
    /// Target day of that target (`YYYYMMDD`)
    pub target_day: Option<u32>,
    /// Completion of the target in basis points, and whether it carries `*`: the target is of the
    /// window's side and orders of that side are working
    pub progress: Option<(i64, bool)>,
    /// Working orders of the window's side
    pub same: Working,
    /// Working orders of the other side (shown only)
    pub opposite: Working,
    /// Latest price
    pub latest: Option<Price>,
    /// Price field text
    pub price_text: String,
    /// Limit price of the order (an A-share price with two decimals)
    pub price: Option<Price>,
    /// Why the price field cannot be used (also when empty)
    pub price_error: Option<FieldError>,
    /// The field edited last
    pub driver: Driver,
    /// Amount field text
    pub amount_text: String,
    /// Quantity field text, in lots
    pub qty_text: String,
    /// Percentage field text, without `%`
    pub pct_text: String,
    /// Why the driving field cannot be used
    pub input_error: Option<InputError>,
    /// Base of the percentage
    pub base: Option<Amount>,
    /// The base counts working orders: the percentage and its share carry `*`
    pub base_marked: bool,
    /// Why the percentage is off when the base explains it
    pub pct_off: Option<PctOff>,
    /// What the order does to a short position, if anything
    pub short: Option<ShortMove>,
    /// Most shares of a close: the sellable shares of a sell, the whole lots of a buy back
    pub cap: Option<u64>,
    /// Shares of the short a buy back leaves as an odd lot
    pub odd_lot: u64,
    /// The sellable shares do not take today's sells into account (no targets answer)
    pub t1_unconfirmed: bool,
    /// The order was cut to the sellable shares
    pub clamped: bool,
    /// Shares of the order
    pub shares: Option<u64>,
    /// Amount of the order: price × shares
    pub amount: Option<Amount>,
    /// Amount of the order ÷ base, in basis points
    pub of_gap_bp: Option<i64>,
    /// Amount of the order ÷ equity, in basis points
    pub of_equity_bp: Option<i64>,
    /// A buy above the available cash
    pub cash: Option<CashWarning>,
    /// What the order would take beyond the latest risk plan
    pub risk: Vec<RiskWarning>,
    /// The market's risk control runs in shadow mode: nothing is refused
    pub risk_shadow: bool,
    /// Whether confirm sends the order, or why not
    pub confirm: Result<(), Blocked>,
}

impl TicketView {
    /// Whether the percentage field and the shortcuts take input: a positive base.
    pub fn pct_enabled(&self) -> bool {
        self.base.is_some_and(Amount::is_positive)
    }

    /// The target's completion in the header: `45.42%*`, `45.42%`, or `—`.
    pub fn progress_text(&self) -> String {
        self.progress
            .map_or_else(|| NO_VALUE.to_string(), |(bp, star)| with_star(bp, star))
    }

    /// The order amount: `684,000.00`, or `—`.
    pub fn order_amount_text(&self) -> String {
        self.amount.map_or_else(|| NO_VALUE.to_string(), grouped)
    }

    /// Share of the base: `52.80%*`, or `—`.
    pub fn of_gap_text(&self) -> String {
        self.of_gap_bp
            .map_or_else(|| NO_VALUE.to_string(), |bp| with_star(bp, self.base_marked))
    }

    /// Share of the equity: `11.42%`, or `—`.
    pub fn of_equity_text(&self) -> String {
        self.of_equity_bp.map_or_else(|| NO_VALUE.to_string(), pct_text)
    }

    /// Whether the share of the base is above 100% (warning colour; it does not block).
    pub fn over_gap(&self) -> bool {
        self.of_gap_bp.is_some_and(|bp| bp > WHOLE_BP)
    }

    /// Whether the share of the equity is above 100% (warning colour; it does not block).
    pub fn over_equity(&self) -> bool {
        self.of_equity_bp.is_some_and(|bp| bp > WHOLE_BP)
    }
}

/// What the driving field says, before a price turns it into shares.
#[derive(Debug, Clone, Copy)]
enum Typed {
    Amount(Amount),
    Shares(u64),
    Bp(u32),
}

/// The order the fields describe.
#[derive(Debug, Clone, Copy)]
struct Order {
    shares: u64,
    clamped: bool,
    amount: Amount,
}

/// Shares of an order for `typed` at `price` with the percentage base `base`, before the sell cap.
fn shares_of(typed: Typed, price: Price, base: Option<Amount>) -> Result<u64, Blocked> {
    let lots_for = |a: Amount, e: InputError| {
        target_lots(a, Some(price))
            .and_then(|l| l.checked_mul(SHARES_PER_LOT))
            .ok_or(Blocked::Input(e))
    };
    match typed {
        Typed::Shares(s) => Ok(s),
        Typed::Amount(a) => lots_for(a, InputError::Field(FieldError::Price)),
        Typed::Bp(bp) => {
            let base = base.ok_or(Blocked::NoBase)?;
            let a = base
                .mul_div_floor(i64::from(bp), WHOLE_BP)
                .ok_or(Blocked::Input(InputError::Percent))?
                .floor_to(2);
            lots_for(a, InputError::Percent)
        }
    }
}

/// The order of `typed` at `price`, cut to `cap`.
fn order_of(
    price: Result<Price, FieldError>,
    typed: Option<Result<Typed, InputError>>,
    base: Option<Amount>,
    cap: Option<u64>,
) -> Result<Order, Blocked> {
    let price = price.map_err(Blocked::Price)?;
    if !lot_value(price).is_positive() {
        return Err(Blocked::Price(FieldError::Price));
    }
    let typed = typed.ok_or(Blocked::Empty)?.map_err(Blocked::Input)?;
    let raw = shares_of(typed, price, base)?;
    let shares = clamp_close(raw, cap);
    Ok(Order {
        shares,
        clamped: shares < raw,
        amount: value_of(price, shares),
    })
}

/// The figures of the target `t` at the plan's previous close with the working orders of `inputs`.
fn target_figures(t: &TargetSnapshot, inputs: &TicketInputs) -> Option<TargetFigures> {
    let side = t.side?;
    let (same, opposite) = same_and_opposite((inputs.buy, inputs.sell), side);
    Some(TargetFigures::compute(
        side,
        t.amount,
        Legs::of(t),
        inputs.plan,
        same,
        opposite,
    ))
}

/// The text a price fills the price field with.
fn price_text(p: Price) -> String {
    cna_price(p).to_string()
}

/// What the user typed and what the window reads.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TicketState {
    kind: TicketKind,
    /// Side of the order, fixed when the window opened
    side: Side,
    symbol: String,
    price_text: String,
    /// The user edited the price field
    price_edited: bool,
    driver: Driver,
    /// Text of the driving field
    driver_text: String,
    inputs: TicketInputs,
}

impl TicketState {
    /// What the driving field says; `None` when nothing is typed.
    fn typed(&self, cap: Option<u64>) -> Option<Result<Typed, InputError>> {
        let text = self.driver_text.as_str();
        match self.driver {
            Driver::None => None,
            Driver::Amount => Some(parse_amount(text).map(Typed::Amount).map_err(InputError::Field)),
            Driver::Qty => Some(
                parse_ticket_lots(text, cap)
                    .map(Typed::Shares)
                    .map_err(InputError::Field),
            ),
            Driver::Pct => Some(parse_pct(text).map(Typed::Bp).ok_or(InputError::Percent)),
        }
    }

    fn view(&self) -> TicketView {
        let side = self.side;
        let inputs = &self.inputs;
        let (same, opposite) = same_and_opposite((inputs.buy, inputs.sell), side);
        let active = inputs.active_target();
        let target = active.and_then(|t| target_figures(t, inputs));
        let progress = target.and_then(|f| f.done_bp.map(|bp| (bp, f.side == side && f.star())));
        let close = (self.kind == TicketKind::Close).then(|| inputs.close_cap(side));
        let short = match (self.kind, side) {
            (TicketKind::Close, Side::Buy) => Some(ShortMove::Cover),
            (TicketKind::Open, Side::Sell) if inputs.qty < 0 => Some(ShortMove::Add),
            (TicketKind::Open, Side::Sell) => Some(ShortMove::Open),
            _ => None,
        };
        let cap = close.map(|c| c.shares);
        let price = parse_price(&self.price_text).map(cna_price);
        let (base, pct_off) = match target {
            Some(f) if f.side == side => {
                let base = f.gap_base();
                (Some(base), (!base.is_positive()).then_some(PctOff::TargetReached))
            }
            _ if self.kind == TicketKind::Open => {
                let off = if !inputs.targets_known {
                    PctOff::NoTargets
                } else if side == Side::Buy {
                    PctOff::NoBuyTarget
                } else {
                    PctOff::NoSellTarget
                };
                (None, Some(off))
            }
            _ => (price.ok().map(|p| value_of(p, cap.unwrap_or(0))), None),
        };
        // Only a close that sells takes the decimal lots of an odd lot; every other order goes in
        // whole lots.
        let typed = self.typed(cap.filter(|_| side == Side::Sell));
        let order = order_of(price, typed, base, cap);
        let ok = order.ok();
        let computed = |d: Driver| -> String {
            let Some(o) = ok else {
                return NO_VALUE.to_string();
            };
            match d {
                Driver::Amount => grouped(o.amount),
                Driver::Qty => format_lots(o.shares),
                Driver::Pct => base
                    .and_then(|b| ratio_bp(o.amount, b))
                    .map_or_else(|| NO_VALUE.to_string(), pct_field),
                Driver::None => String::new(),
            }
        };
        let text = |d: Driver| match self.driver {
            Driver::None => String::new(),
            driver if driver == d => self.driver_text.clone(),
            _ => computed(d),
        };
        let confirm = match (order, cap) {
            (_, Some(0)) if short == Some(ShortMove::Cover) => Err(Blocked::NothingToCover),
            (_, Some(0)) => Err(Blocked::NothingToSell),
            (Err(b), _) => Err(b),
            (Ok(o), _) if o.shares == 0 => Err(Blocked::Zero),
            (Ok(_), _) => Ok(()),
        };
        TicketView {
            side,
            target,
            target_day: active.map(|t| t.trading_day),
            progress,
            same,
            opposite,
            latest: inputs.latest,
            price_text: self.price_text.clone(),
            price: price.ok(),
            price_error: price.err(),
            driver: self.driver,
            amount_text: text(Driver::Amount),
            qty_text: text(Driver::Qty),
            pct_text: text(Driver::Pct),
            input_error: typed.and_then(Result::err),
            base,
            base_marked: base.is_some() && same.any(),
            pct_off,
            short,
            cap,
            odd_lot: close.map_or(0, |c| c.odd_lot),
            t1_unconfirmed: self.kind == TicketKind::Close && side == Side::Sell && !inputs.targets_known,
            clamped: ok.is_some_and(|o| o.clamped),
            shares: ok.map(|o| o.shares),
            amount: ok.map(|o| o.amount),
            of_gap_bp: ok.and_then(|o| ratio_bp(o.amount, base?)),
            of_equity_bp: ok.and_then(|o| ratio_bp(o.amount, inputs.equity?)),
            cash: ok
                .and_then(|o| cash_warning(side, o.amount, available(inputs.cash.as_ref(), inputs.unreported_buys))),
            risk: ok.map_or_else(Vec::new, |o| {
                risk_warnings(side, o.shares, o.amount, inputs.risk.as_ref())
            }),
            risk_shadow: inputs.risk.as_ref().is_some_and(|r| r.shadow),
            confirm,
        }
    }
}

/// An open or close order window of one A-share symbol: what was typed, what the application
/// last gave it, and the view of both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ticket {
    state: TicketState,
    view: TicketView,
}

impl Ticket {
    /// The `kind` window of `symbol`, its price field filled with the latest price; its side
    /// follows the position and the active target of `inputs` ([`TicketKind::side_for`]) and stays
    /// while it is open.
    pub fn open(kind: TicketKind, symbol: impl Into<String>, inputs: TicketInputs) -> Ticket {
        let target = inputs.active_target().and_then(|t| t.side);
        let state = TicketState {
            kind,
            side: kind.side_for(inputs.qty, target),
            symbol: symbol.into(),
            price_text: inputs.latest.map(price_text).unwrap_or_default(),
            price_edited: false,
            driver: Driver::None,
            driver_text: String::new(),
            inputs,
        };
        let view = state.view();
        Ticket { state, view }
    }

    /// Which window.
    pub fn kind(&self) -> TicketKind {
        self.state.kind
    }

    /// Side of the window's order.
    pub fn side(&self) -> Side {
        self.state.side
    }

    /// The symbol.
    pub fn symbol(&self) -> &str {
        &self.state.symbol
    }

    /// What the window shows.
    pub fn view(&self) -> &TicketView {
        &self.view
    }

    /// Computes the view again from the fields and the inputs.
    pub fn recompute(&mut self) {
        self.view = self.state.view();
    }

    /// The price field changed.
    pub fn set_price_text(&mut self, text: impl Into<String>) {
        self.state.price_text = text.into();
        self.state.price_edited = true;
        self.recompute();
    }

    /// Rewrites a valid price with two decimals (after the field loses focus).
    pub fn tidy_price(&mut self) {
        if let Ok(p) = parse_price(&self.state.price_text) {
            self.state.price_text = price_text(p);
            self.recompute();
        }
    }

    /// Puts the latest price into the price field.
    pub fn use_latest(&mut self) {
        if let Some(p) = self.state.inputs.latest {
            self.state.price_text = price_text(p);
            self.state.price_edited = true;
            self.recompute();
        }
    }

    /// The `driver` field now reads `text`; an empty text clears the three fields.
    fn drive(&mut self, driver: Driver, text: String) {
        if text.trim().is_empty() {
            self.state.driver = Driver::None;
            self.state.driver_text.clear();
        } else {
            self.state.driver = driver;
            self.state.driver_text = text;
        }
        self.recompute();
    }

    /// The amount field changed.
    pub fn set_amount_text(&mut self, text: impl Into<String>) {
        self.drive(Driver::Amount, text.into());
    }

    /// The quantity field (lots) changed.
    pub fn set_qty_text(&mut self, text: impl Into<String>) {
        self.drive(Driver::Qty, text.into());
    }

    /// The percentage field changed.
    pub fn set_pct_text(&mut self, text: impl Into<String>) {
        self.drive(Driver::Pct, text.into());
    }

    /// A shortcut button: the percentage field becomes `pct`.
    pub fn shortcut(&mut self, pct: u32) {
        self.drive(Driver::Pct, pct.to_string());
    }

    /// The inputs of this frame. An empty price field the user never edited takes the first latest
    /// price.
    pub fn update_inputs(&mut self, inputs: TicketInputs) {
        let fill = !self.state.price_edited && self.state.price_text.is_empty() && inputs.latest.is_some();
        if !fill && inputs == self.state.inputs {
            return;
        }
        if fill {
            self.state.price_text = inputs.latest.map(price_text).unwrap_or_default();
        }
        self.state.inputs = inputs;
        self.recompute();
    }

    /// The order confirm sends: a day limit order for the shares of the view; `None` while confirm
    /// is off.
    pub fn order(&self) -> Option<NewOrderRequest> {
        let v = &self.view;
        v.confirm.ok()?;
        Some(
            NewOrderRequest::limit(None, self.state.symbol.clone(), v.side, v.price?, v.shares?)
                .with_tif(TimeInForce::Day),
        )
    }
}

// ========== Off-hours queue ==========

/// Start of the off-hours queue's direct interval of A-shares, Shanghai time.
const DIRECT_FROM: (u32, u32) = (9, 29);
/// End of that interval (exclusive), Shanghai time.
const DIRECT_UNTIL: (u32, u32) = (14, 55);

/// Whether an A-share order sent at `now_us` goes to the off-hours queue as far as the window can
/// tell: the reported market state (`state`) is a non-trading day, or the Shanghai clock is outside
/// Monday to Friday 09:29–14:55. The account service decides; the clock knows no holidays.
pub fn queue_window_by_clock(state: Option<u8>, now_us: u64) -> bool {
    if state.and_then(MarketState::from_u8) == Some(MarketState::NonTrading) {
        return true;
    }
    let Some(local) = utc_to_market_local(Market::CnA, i64::try_from(now_us).unwrap_or(i64::MAX)) else {
        return true;
    };
    let at = |(h, m): (u32, u32)| NaiveTime::from_hms_opt(h, m, 0).unwrap_or_default();
    matches!(local.weekday(), Weekday::Sat | Weekday::Sun)
        || local.time() < at(DIRECT_FROM)
        || local.time() >= at(DIRECT_UNTIL)
}

#[cfg(test)]
mod tests {
    use kunlun_client::{OrdType, TargetSource};

    use super::*;

    /// 2026-11-09 00:00 Shanghai (a Monday).
    const MON: u64 = 1_794_153_600_000_000;
    const DAY: u32 = 20_261_109;

    fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    fn working(shares: u64, amount: &str) -> Working {
        Working {
            shares,
            amount: amt(amount),
            estimated: false,
        }
    }

    fn target(side: Option<Side>, amount: &str, (bq, ba): (i64, &str), (sq, sa): (i64, &str)) -> TargetSnapshot {
        TargetSnapshot {
            market: Market::CnA,
            symbol: "600519".into(),
            ccy: Ccy::CNY,
            trading_day: DAY,
            side,
            amount: amt(amount),
            rev: 2,
            set_us: 0,
            set_session_id: 0,
            source: TargetSource::Client,
            prev_side: None,
            prev_amount: Amount::ZERO,
            legs_day: DAY,
            day_buy_qty: bq,
            day_buy_amt: amt(ba),
            day_sell_qty: sq,
            day_sell_amt: amt(sa),
            note: String::new(),
        }
    }

    fn cash(recallable: &str) -> CashSnapshot {
        CashSnapshot {
            ccy: Ccy::CNY,
            transfers: amt("1200000"),
            flows: Amount::ZERO,
            cash: amt("1200000"),
            orders: Amount::ZERO,
            margin: Amount::ZERO,
            recallable: amt(recallable),
        }
    }

    /// 2,000 shares carried in, 1,000 bought for 1,705,000.00 and 200 sold for 342,400.00 today, a
    /// buy target of 3,000,000.00, latest price and previous close 1,710.00, equity 5,988,000.00,
    /// cash to spare.
    fn buy_target() -> TicketInputs {
        TicketInputs {
            latest: Some(px("1710.00")),
            plan: Some(px("1710.00")),
            buy: Working::default(),
            sell: Working::default(),
            targets_known: true,
            target: Some(target(Some(Side::Buy), "3000000", (1_000, "1705000"), (200, "342400"))),
            qty: 2_800,
            q_open: 2_000,
            equity: Some(amt("5988000")),
            cash: Some(cash("10000000")),
            unreported_buys: Amount::ZERO,
            risk: None,
        }
    }

    /// The same with 2 lots at 1,710.00 working on the buy side.
    fn buy_target_working() -> TicketInputs {
        TicketInputs {
            buy: working(200, "342000"),
            ..buy_target()
        }
    }

    fn fields(t: &Ticket) -> (&str, &str, &str) {
        let v = t.view();
        (v.amount_text.as_str(), v.qty_text.as_str(), v.pct_text.as_str())
    }

    fn line(t: &Ticket) -> [String; 3] {
        let v = t.view();
        [v.order_amount_text(), v.of_gap_text(), v.of_equity_text()]
    }

    #[test]
    fn linked_inputs_without_working_orders() {
        let mut t = Ticket::open(TicketKind::Open, "600519", buy_target());
        assert_eq!((t.kind(), t.symbol()), (TicketKind::Open, "600519"));
        let v = t.view();
        assert_eq!(
            (v.side, v.latest, v.price_text.as_str(), v.price, v.price_error),
            (Side::Buy, Some(px("1710.00")), "1710.00", Some(px("1710.00")), None)
        );
        assert_eq!(
            (v.driver, fields(&t), v.confirm),
            (Driver::None, ("", "", ""), Err(Blocked::Empty))
        );
        assert_eq!(line(&t), ["—", "—", "—"]);
        assert_eq!(
            (v.base, v.base_marked, v.pct_off, v.cap, v.t1_unconfirmed),
            (Some(amt("1637400")), false, None, None, false)
        );
        assert!(v.pct_enabled());
        // Header: the target, the day's trades and the gap in lots.
        let f = v.target.unwrap();
        assert_eq!(
            (f.side, f.amount, f.traded, f.gap, f.qty_gap),
            (Side::Buy, amt("3000000"), amt("1362600"), amt("1637400"), Some(1_000))
        );
        assert_eq!((v.progress_text(), v.target_day), ("45.42%".to_string(), Some(DAY)));
        assert!(!v.same.any() && !v.opposite.any());

        t.shortcut(50);
        assert_eq!((t.view().driver, fields(&t)), (Driver::Pct, ("855,000.00", "5", "50")));
        assert_eq!(line(&t), ["855,000.00", "52.22%", "14.28%"]);
        assert_eq!(
            (t.view().shares, t.view().amount, t.view().confirm),
            (Some(500), Some(amt("855000")), Ok(()))
        );
        t.set_amount_text("818700");
        assert_eq!(
            (t.view().driver, fields(&t)),
            (Driver::Amount, ("818700", "5", "52.22"))
        );
        assert_eq!(line(&t), ["855,000.00", "52.22%", "14.28%"]);
        t.set_qty_text("3");
        assert_eq!(
            (t.view().driver, fields(&t)),
            (Driver::Qty, ("513,000.00", "3", "31.33"))
        );
        assert_eq!(line(&t), ["513,000.00", "31.33%", "8.57%"]);
        t.shortcut(100);
        assert_eq!(fields(&t), ("1,710,000.00", "10", "100"));
        assert_eq!(line(&t), ["1,710,000.00", "104.43%", "28.56%"]);
        assert!(
            t.view().over_gap() && !t.view().over_equity(),
            "above the gap by less than a lot"
        );
        assert_eq!((t.view().of_gap_bp, t.view().of_equity_bp), (Some(10_443), Some(2_856)));
        t.shortcut(0);
        assert_eq!(fields(&t), ("0.00", "0", "0"));
        assert_eq!(line(&t), ["0.00", "0.00%", "0.00%"]);
        assert_eq!(t.view().confirm, Err(Blocked::Zero));
        assert_eq!(t.order(), None);
        // Emptying the driving field empties the others.
        t.set_pct_text(" ");
        assert_eq!(
            (t.view().driver, fields(&t), t.view().confirm),
            (Driver::None, ("", "", ""), Err(Blocked::Empty))
        );
    }

    #[test]
    fn linked_inputs_with_working_orders_of_the_side() {
        let mut t = Ticket::open(TicketKind::Open, "600519", buy_target_working());
        let v = t.view();
        assert_eq!(
            (v.progress_text(), v.same.shares, v.same.amount),
            ("45.42%*".to_string(), 200, amt("342000"))
        );
        assert_eq!(
            (v.target.unwrap().gap, v.target.unwrap().qty_gap),
            (amt("1295400"), Some(800))
        );
        assert_eq!((v.base, v.base_marked), (Some(amt("1295400")), true));

        t.shortcut(50);
        assert_eq!(fields(&t), ("684,000.00", "4", "50"));
        assert_eq!(line(&t), ["684,000.00", "52.80%*", "11.42%"]);
        t.set_amount_text("647700");
        assert_eq!(fields(&t), ("647700", "4", "52.80"));
        assert_eq!(line(&t), ["684,000.00", "52.80%*", "11.42%"]);
        t.set_qty_text("3");
        assert_eq!(fields(&t), ("513,000.00", "3", "39.60"));
        assert_eq!(line(&t), ["513,000.00", "39.60%*", "8.57%"]);
        t.shortcut(100);
        assert_eq!(fields(&t), ("1,368,000.00", "8", "100"));
        assert_eq!(line(&t), ["1,368,000.00", "105.60%*", "22.85%"]);
        assert!(t.view().over_gap());
        t.set_price_text("1,700.00");
        assert_eq!(
            t.view().price_error,
            Some(FieldError::Price),
            "no separators in a price"
        );
        t.set_price_text("1700.00");
        assert_eq!(fields(&t), ("1,360,000.00", "8", "100"));
        assert_eq!(line(&t), ["1,360,000.00", "104.99%*", "22.71%"]);
    }

    #[test]
    fn working_orders_that_change_while_open_move_the_base() {
        let mut t = Ticket::open(TicketKind::Open, "600519", buy_target_working());
        t.shortcut(50);
        assert_eq!((fields(&t), t.view().base_marked), (("684,000.00", "4", "50"), true));
        // The 2 lots filled elsewhere or were cancelled: the base grows, the star goes, "50" stays.
        t.update_inputs(buy_target());
        assert_eq!((t.view().base, t.view().base_marked), (Some(amt("1637400")), false));
        assert_eq!(fields(&t), ("855,000.00", "5", "50"));
        assert_eq!(line(&t), ["855,000.00", "52.22%", "14.28%"]);
        assert_eq!(t.view().progress_text(), "45.42%");
        // The same inputs again change nothing.
        let before = t.clone();
        t.update_inputs(buy_target());
        assert_eq!(t, before);
        t.recompute();
        assert_eq!(t, before);
    }

    #[test]
    fn a_price_that_cannot_be_used_blanks_what_follows() {
        let mut t = Ticket::open(TicketKind::Open, "600519", buy_target());
        t.shortcut(50);
        t.set_price_text("");
        let v = t.view();
        assert_eq!((v.price_error, v.price), (Some(FieldError::Required), None));
        assert_eq!(fields(&t), ("—", "—", "50"));
        assert_eq!(line(&t), ["—", "—", "—"]);
        assert_eq!(
            (v.confirm, v.shares, v.cash),
            (Err(Blocked::Price(FieldError::Required)), None, None)
        );
        assert_eq!(t.order(), None);
        t.set_price_text("0");
        assert_eq!(t.view().confirm, Err(Blocked::Price(FieldError::NotPositive)));
        t.set_price_text("0.00000000001");
        assert_eq!(
            t.view().confirm,
            Err(Blocked::Price(FieldError::Price)),
            "a price worth nothing per lot"
        );
        // The latest price comes back with the button; a typed price is tidied when the field is left.
        t.use_latest();
        assert_eq!(
            (t.view().price_text.as_str(), fields(&t)),
            ("1710.00", ("855,000.00", "5", "50"))
        );
        t.set_price_text("1700");
        t.tidy_price();
        assert_eq!(t.view().price_text, "1700.00");
    }

    #[test]
    fn the_price_field_takes_the_first_latest_price_until_edited() {
        let mut t = Ticket::open(
            TicketKind::Open,
            "600519",
            TicketInputs {
                latest: None,
                ..buy_target()
            },
        );
        assert_eq!(
            (t.view().price_text.as_str(), t.view().price_error),
            ("", Some(FieldError::Required))
        );
        t.update_inputs(buy_target());
        assert_eq!(t.view().price_text, "1710.00");
        t.update_inputs(TicketInputs {
            latest: Some(px("1712.00")),
            ..buy_target()
        });
        assert_eq!(
            t.view().price_text,
            "1710.00",
            "a later price does not overwrite the field"
        );
        // A field the user emptied stays empty.
        let mut t = Ticket::open(
            TicketKind::Open,
            "600519",
            TicketInputs {
                latest: None,
                ..buy_target()
            },
        );
        t.set_price_text("");
        t.update_inputs(buy_target());
        assert_eq!(t.view().price_text, "");
        // A three-decimal price stays as it is.
        let t = Ticket::open(
            TicketKind::Open,
            "510300",
            TicketInputs {
                latest: Some(px("3.912")),
                ..buy_target()
            },
        );
        assert_eq!(t.view().price_text, "3.912");
    }

    #[test]
    fn the_percentage_is_off_without_a_base() {
        // A buy target reached counting the working orders: 600 shares working for 1,026,000.00.
        let reached = TicketInputs {
            target: Some(target(Some(Side::Buy), "1000000", (0, "0"), (0, "0"))),
            buy: working(600, "1026000"),
            ..buy_target()
        };
        let mut t = Ticket::open(TicketKind::Open, "600519", reached);
        let v = t.view();
        assert_eq!(
            (v.base, v.base_marked, v.pct_off, v.pct_enabled()),
            (Some(Amount::ZERO), true, Some(PctOff::TargetReached), false)
        );
        assert_eq!(v.target.unwrap().gap, amt("-26000"));
        // The amount and the quantity still work; the share of the base has no value.
        t.set_qty_text("1");
        assert_eq!((fields(&t), t.view().confirm), (("171,000.00", "1", "—"), Ok(())));
        assert_eq!(line(&t), ["171,000.00", "—", "2.86%"]);
        t.shortcut(50);
        assert_eq!(
            (fields(&t), t.view().confirm),
            (("0.00", "0", "50"), Err(Blocked::Zero))
        );

        // A sell target, no target and no targets answer: the open window has no base.
        let sell = TicketInputs {
            target: Some(target(Some(Side::Sell), "500000", (0, "0"), (0, "0"))),
            ..buy_target()
        };
        let none = TicketInputs {
            target: Some(target(None, "0", (0, "0"), (0, "0"))),
            ..buy_target()
        };
        let unknown = TicketInputs {
            targets_known: false,
            ..buy_target()
        };
        for (inputs, off) in [
            (sell, PctOff::NoBuyTarget),
            (none, PctOff::NoBuyTarget),
            (unknown, PctOff::NoTargets),
        ] {
            let mut t = Ticket::open(TicketKind::Open, "600519", inputs);
            assert_eq!(
                (t.view().base, t.view().pct_off, t.view().base_marked),
                (None, Some(off), false)
            );
            t.shortcut(50);
            assert_eq!((t.view().confirm, fields(&t)), (Err(Blocked::NoBase), ("—", "—", "50")));
            t.set_qty_text("2");
            assert_eq!((t.view().confirm, fields(&t)), (Ok(()), ("342,000.00", "2", "—")));
        }
        // The open window of a sell target still shows that target, without a star on its progress.
        let sell = TicketInputs {
            target: Some(target(Some(Side::Sell), "500000", (0, "0"), (100, "171000"))),
            sell: working(100, "171200"),
            ..buy_target()
        };
        let t = Ticket::open(TicketKind::Open, "600519", sell);
        assert_eq!(
            (t.view().progress, t.view().target.unwrap().star()),
            (Some((3_420, false)), true)
        );
    }

    #[test]
    fn fields_that_cannot_be_used() {
        let mut t = Ticket::open(TicketKind::Open, "600519", buy_target());
        for (text, e) in [
            ("0", FieldError::NotPositive),
            ("-5", FieldError::NotPositive),
            ("abc", FieldError::Price),
            ("1.234", FieldError::Price),
            ("1,2", FieldError::Price),
        ] {
            t.set_amount_text(text);
            let v = t.view();
            assert_eq!(
                (v.input_error, v.confirm),
                (Some(InputError::Field(e)), Err(Blocked::Input(InputError::Field(e)))),
                "{text}"
            );
            assert_eq!(fields(&t), (text, "—", "—"));
        }
        t.set_amount_text("1,234.5");
        assert_eq!((t.view().input_error, fields(&t)), (None, ("1,234.5", "1", "10.44")));
        for text in ["1.5", "0", "x"] {
            t.set_qty_text(text);
            assert_eq!(
                t.view().input_error,
                Some(InputError::Field(FieldError::Lots)),
                "{text}: a buy takes whole lots"
            );
        }
        for text in ["1000", "-1", "12.345", "%"] {
            t.set_pct_text(text);
            assert_eq!(
                (t.view().input_error, t.view().confirm),
                (Some(InputError::Percent), Err(Blocked::Input(InputError::Percent))),
                "{text}"
            );
        }
        // 12.5% of 1,637,400.00 is 204,675.00: 2 lots; the field keeps what was typed.
        t.set_pct_text("12.5%");
        assert_eq!((t.view().input_error, fields(&t)), (None, ("342,000.00", "2", "12.5%")));
    }

    #[test]
    fn percentages_parse_to_basis_points() {
        let ok = [
            ("50", 5_000),
            ("50%", 5_000),
            (" 12.5 ", 1_250),
            ("12.50", 1_250),
            ("0", 0),
            ("0.01", 1),
            ("999.99", 99_999),
            ("100 %", 10_000),
            ("007", 700),
        ];
        for (text, bp) in ok {
            assert_eq!(parse_pct(text), Some(bp), "{text}");
        }
        let bad = [
            "",
            " ",
            "%",
            "-5",
            "+5",
            "1000",
            "999.991",
            "1.234",
            ".5",
            "5.",
            "1,000",
            "50%%",
            "abc",
            "１２",
            "1e2",
            "99999999999999999999",
        ];
        for text in bad {
            assert_eq!(parse_pct(text), None, "{text}");
        }
        assert_eq!(
            SHORTCUTS.map(|p| parse_pct(&p.to_string())),
            [Some(0), Some(2_000), Some(5_000), Some(8_000), Some(10_000)]
        );
    }

    #[test]
    fn a_sell_takes_whole_lots_or_exactly_what_may_be_sold() {
        assert_eq!(parse_ticket_lots("2", Some(150)), Ok(200));
        assert_eq!(parse_ticket_lots("1.5", Some(150)), Ok(150));
        assert_eq!(parse_ticket_lots(" 1.50 ", Some(150)), Ok(150));
        assert_eq!(parse_ticket_lots("1.5", Some(200)), Err(FieldError::Lots));
        assert_eq!(
            parse_ticket_lots("1.5", None),
            Err(FieldError::Lots),
            "a buy takes whole lots"
        );
        assert_eq!(parse_ticket_lots("0.01", Some(1)), Ok(1));
        assert_eq!(parse_ticket_lots("2.0", Some(200)), Ok(200));
        assert_eq!(parse_ticket_lots("0", Some(0)), Err(FieldError::Lots));
        assert_eq!(parse_ticket_lots("0.0", Some(0)), Err(FieldError::Lots));
        assert_eq!(parse_ticket_lots("1.505", Some(150)), Err(FieldError::Lots));
        assert_eq!(parse_ticket_lots("", Some(150)), Err(FieldError::Required));

        // Inside the close window: 1.5 lots when 2 lots may be sold is an error.
        let two = TicketInputs {
            target: Some(target(None, "0", (0, "0"), (0, "0"))),
            qty: 200,
            q_open: 200,
            ..buy_target()
        };
        let mut t = Ticket::open(TicketKind::Close, "600519", two);
        t.set_qty_text("1.5");
        assert_eq!(
            (t.view().input_error, t.view().confirm),
            (
                Some(InputError::Field(FieldError::Lots)),
                Err(Blocked::Input(InputError::Field(FieldError::Lots)))
            )
        );
        t.set_qty_text("2");
        assert_eq!((t.view().shares, t.view().confirm), (Some(200), Ok(())));
    }

    #[test]
    fn sellable_shares_follow_t_plus_one_and_the_working_sells() {
        assert_eq!(sell_cap(2_800, 2_000, Some(200), 300), 1_500);
        assert_eq!(sell_cap(2_800, 2_000, Some(200), 1_800), 0);
        assert_eq!(sell_cap(2_800, 2_000, Some(200), 2_000), 0);
        assert_eq!(sell_cap(1_800, 2_000, Some(200), 0), 1_800);
        assert_eq!(
            sell_cap(1_000, 2_000, Some(0), 0),
            1_000,
            "sold below the opening quantity"
        );
        assert_eq!(sell_cap(150, 150, Some(0), 0), 150);
        assert_eq!(sell_cap(500, 0, Some(0), 0), 0, "bought today only");
        assert_eq!(sell_cap(2_800, 2_000, None, 300), 2_500, "without today's sells");
        assert_eq!(sell_cap(-100, -100, Some(0), 0), 0);
        assert_eq!(sell_cap(100, 300, Some(400), 0), 0);
        assert_eq!(clamp_close(200, Some(150)), 150);
        assert_eq!(clamp_close(100, Some(150)), 100);
        assert_eq!(clamp_close(1_000_000, None), 1_000_000);
        // A long position's close is a sell of the sellable shares.
        assert_eq!(
            close_cap(Side::Sell, 2_800, 2_000, Some(200), (500, 300)),
            CloseCap {
                side: Side::Sell,
                shares: 1_500,
                odd_lot: 0,
                bought_today: false
            }
        );
        // Bought today only: nothing to sell before the next trading day.
        assert_eq!(
            close_cap(Side::Sell, 2_000, 0, Some(0), (0, 0)),
            CloseCap {
                side: Side::Sell,
                shares: 0,
                odd_lot: 0,
                bought_today: true
            }
        );
        assert!(
            close_cap(Side::Sell, 2_000, 500, Some(500), (0, 0)).bought_today,
            "what was held at the open is sold"
        );
        assert!(
            !close_cap(Side::Sell, 2_000, 0, None, (0, 0)).bought_today,
            "not known without the day's sells"
        );
    }

    #[test]
    fn a_short_position_is_bought_back_in_whole_lots() {
        // The close window buys back a short position; anything else it sells. The open window buys.
        assert_eq!(
            [-300, -1, 0, 300].map(|q| TicketKind::Close.side_for(q, None)),
            [Side::Buy, Side::Buy, Side::Sell, Side::Sell]
        );
        assert_eq!(
            [-300, 0, 300].map(|q| TicketKind::Close.side_for(q, Some(Side::Sell))),
            [Side::Buy, Side::Sell, Side::Sell],
            "a target does not turn a close"
        );
        // |qty| less the working buys, in whole lots; the odd lot is left over.
        assert_eq!((cover_cap(-300, 0), cover_odd_lot(-300, 0)), (300, 0));
        assert_eq!((cover_cap(-350, 0), cover_odd_lot(-350, 0)), (300, 50));
        assert_eq!((cover_cap(-350, 100), cover_odd_lot(-350, 100)), (200, 50));
        assert_eq!((cover_cap(-50, 0), cover_odd_lot(-50, 0)), (0, 50), "an odd lot alone");
        assert_eq!(
            (cover_cap(-300, 300), cover_odd_lot(-300, 300)),
            (0, 0),
            "the working buys cover it"
        );
        assert_eq!((cover_cap(-300, 500), cover_odd_lot(-300, 500)), (0, 0));
        assert_eq!(
            (cover_cap(0, 0), cover_cap(300, 0), cover_odd_lot(300, 0)),
            (0, 0, 0),
            "nothing short"
        );
        assert_eq!(cover_cap(i64::MIN, 0), 9_223_372_036_854_775_800);
        // No T+1 for a buy: shares sold or held at the open do not matter.
        assert_eq!(
            close_cap(Side::Buy, -350, 0, Some(0), (100, 300)),
            CloseCap {
                side: Side::Buy,
                shares: 200,
                odd_lot: 50,
                bought_today: false
            }
        );
        assert_eq!(close_cap(Side::Buy, -350, -350, None, (0, 0)).shares, 300);
    }

    /// 350 shares short of 600519, at the open too, latest price 1,710.00, no target.
    fn short_350() -> TicketInputs {
        TicketInputs {
            target: Some(target(None, "0", (0, "0"), (0, "0"))),
            qty: -350,
            q_open: -350,
            ..buy_target()
        }
    }

    #[test]
    fn the_close_window_of_a_short_position_buys_it_back() {
        let mut t = Ticket::open(TicketKind::Close, "600519", short_350());
        let v = t.view();
        assert_eq!(
            (t.kind(), t.side(), v.side, v.short),
            (TicketKind::Close, Side::Buy, Side::Buy, Some(ShortMove::Cover))
        );
        // 3 lots may be bought back, the odd 50 shares not; no T+1; the base is the value of the 3 lots.
        assert_eq!((v.cap, v.odd_lot, v.t1_unconfirmed), (Some(300), 50, false));
        assert_eq!(
            (v.base, v.base_marked, v.pct_off, v.pct_enabled()),
            (Some(amt("513000")), false, None, true)
        );
        assert_eq!((v.same, v.opposite), (Working::default(), Working::default()));
        t.shortcut(100);
        assert_eq!(
            (fields(&t), t.view().shares, t.view().clamped, t.view().confirm),
            (("513,000.00", "3", "100"), Some(300), false, Ok(()))
        );
        assert_eq!(line(&t), ["513,000.00", "100.00%", "8.57%"]);
        let req = t.order().unwrap();
        assert_eq!(
            req,
            NewOrderRequest::limit(None, "600519", Side::Buy, px("1710.00"), 300).with_tif(TimeInForce::Day)
        );
        // More than may be bought back is cut to it; lots are whole.
        t.set_qty_text("5");
        assert_eq!((t.view().shares, t.view().clamped), (Some(300), true));
        t.set_qty_text("3.5");
        assert_eq!(
            t.view().input_error,
            Some(InputError::Field(FieldError::Lots)),
            "a buy takes whole lots"
        );
        t.set_amount_text("200000");
        assert_eq!((fields(&t), t.view().shares), (("200000", "2", "66.67"), Some(200)));

        // A buy: above the available cash it is flagged, and still goes out.
        let poor = TicketInputs {
            cash: Some(cash("100000")),
            ..short_350()
        };
        let mut t = Ticket::open(TicketKind::Close, "600519", poor);
        t.shortcut(100);
        assert_eq!(
            (t.view().cash.map(|w| w.avail), t.view().confirm),
            (Some(amt("100000")), Ok(()))
        );

        // Working buys come off the cap and mark the base; once they cover it, nothing is left.
        let working_buys = TicketInputs {
            buy: working(100, "171000"),
            ..short_350()
        };
        let t = Ticket::open(TicketKind::Close, "600519", working_buys);
        assert_eq!(
            (t.view().cap, t.view().odd_lot, t.view().base, t.view().base_marked),
            (Some(200), 50, Some(amt("342000")), true)
        );
        let covered = TicketInputs {
            buy: working(300, "513000"),
            ..short_350()
        };
        let mut t = Ticket::open(TicketKind::Close, "600519", covered);
        t.set_qty_text("1");
        assert_eq!(
            (t.view().cap, t.view().odd_lot, t.view().base, t.view().confirm),
            (Some(0), 50, Some(Amount::ZERO), Err(Blocked::NothingToCover))
        );
        assert!(!t.view().pct_enabled() && t.order().is_none());
        let exact = TicketInputs {
            qty: -300,
            q_open: -300,
            buy: working(300, "513000"),
            ..short_350()
        };
        let t = Ticket::open(TicketKind::Close, "600519", exact);
        assert_eq!(
            (t.view().cap, t.view().odd_lot, t.view().confirm),
            (Some(0), 0, Err(Blocked::NothingToCover))
        );
    }

    #[test]
    fn a_buy_back_takes_the_gap_of_a_buy_target_else_the_value_to_buy_back() {
        // A buy target of 3,000,000.00 (example 7a's trades): the window's side is the target's, so
        // the base is the gap of 1,637,400.00; the order stays within the 3 lots to buy back.
        let buy = TicketInputs {
            target: Some(target(Some(Side::Buy), "3000000", (1_000, "1705000"), (200, "342400"))),
            ..short_350()
        };
        let mut t = Ticket::open(TicketKind::Close, "600519", buy.clone());
        let v = t.view();
        assert_eq!(
            (v.base, v.base_marked, v.pct_off, v.progress_text()),
            (Some(amt("1637400")), false, None, "45.42%".to_string())
        );
        t.shortcut(50);
        assert_eq!(
            (t.view().shares, t.view().clamped, fields(&t).2),
            (Some(300), true, "50")
        );
        assert_eq!(line(&t), ["513,000.00", "31.33%", "8.57%"]);
        // With buys working the gap shrinks and the progress carries `*`.
        let t = Ticket::open(
            TicketKind::Close,
            "600519",
            TicketInputs {
                buy: working(100, "171000"),
                ..buy
            },
        );
        assert_eq!(
            (
                t.view().base,
                t.view().base_marked,
                t.view().progress_text(),
                t.view().cap
            ),
            (Some(amt("1466400")), true, "45.42%*".to_string(), Some(200))
        );
        // A sell target, or no targets answer: the value to buy back, 100% buys back the 3 lots.
        let sell = TicketInputs {
            target: Some(target(Some(Side::Sell), "500000", (0, "0"), (0, "0"))),
            ..short_350()
        };
        let unknown = TicketInputs {
            targets_known: false,
            ..short_350()
        };
        for inputs in [sell, unknown] {
            let mut t = Ticket::open(TicketKind::Close, "600519", inputs);
            assert_eq!(
                (t.view().base, t.view().pct_off, t.view().t1_unconfirmed),
                (Some(amt("513000")), None, false)
            );
            t.shortcut(100);
            assert_eq!((t.view().shares, t.view().confirm), (Some(300), Ok(())));
        }
    }

    #[test]
    fn the_side_stays_while_the_window_is_open() {
        // Bought back elsewhere meanwhile: the window keeps buying, with nothing left to buy back.
        let mut t = Ticket::open(TicketKind::Close, "600519", short_350());
        t.update_inputs(TicketInputs {
            qty: 0,
            q_open: -350,
            ..short_350()
        });
        assert_eq!(
            (t.side(), t.view().cap, t.view().confirm),
            (Side::Buy, Some(0), Err(Blocked::NothingToCover))
        );
        // A long position's window keeps selling.
        let mut t = Ticket::open(TicketKind::Close, "600519", buy_target());
        t.update_inputs(TicketInputs {
            qty: -100,
            ..buy_target()
        });
        assert_eq!((t.side(), t.view().short), (Side::Sell, None));
        // A flat row's open window keeps the side of the target it opened with.
        let flat_sell = TicketInputs {
            target: Some(target(Some(Side::Sell), "500000", (0, "0"), (0, "0"))),
            qty: 0,
            q_open: 0,
            ..buy_target()
        };
        let mut t = Ticket::open(TicketKind::Open, "600519", flat_sell.clone());
        t.update_inputs(TicketInputs {
            target: Some(target(None, "0", (0, "0"), (0, "0"))),
            ..flat_sell
        });
        assert_eq!(
            (t.side(), t.view().short, t.view().pct_off),
            (Side::Sell, Some(ShortMove::Open), Some(PctOff::NoSellTarget))
        );
    }

    #[test]
    fn the_open_window_follows_the_rows_direction() {
        // Long: buys; short: sells, adding to the short; flat: the target's side, else buys.
        assert_eq!(
            [2_800, -350].map(|q| TicketKind::Open.side_for(q, None)),
            [Side::Buy, Side::Sell]
        );
        assert_eq!(
            [2_800, -350].map(|q| TicketKind::Open.side_for(q, Some(Side::Buy))),
            [Side::Buy, Side::Sell],
            "a target does not turn a position"
        );
        assert_eq!(
            [None, Some(Side::Buy), Some(Side::Sell)].map(|s| TicketKind::Open.side_for(0, s)),
            [Side::Buy, Side::Buy, Side::Sell]
        );
        // A flat row with a sell target sells; with a buy target, a cleared one or none it buys.
        let flat = |side: Option<Side>| TicketInputs {
            target: Some(target(side, "500000", (0, "0"), (0, "0"))),
            qty: 0,
            q_open: 0,
            ..buy_target()
        };
        assert_eq!(
            Ticket::open(TicketKind::Open, "600519", flat(Some(Side::Sell))).side(),
            Side::Sell
        );
        assert_eq!(
            Ticket::open(TicketKind::Open, "600519", flat(Some(Side::Buy))).side(),
            Side::Buy
        );
        assert_eq!(Ticket::open(TicketKind::Open, "600519", flat(None)).side(), Side::Buy);
        // Without the targets answer a flat row's target is not known: it buys.
        let unknown = TicketInputs {
            targets_known: false,
            ..flat(Some(Side::Sell))
        };
        assert_eq!(Ticket::open(TicketKind::Open, "600519", unknown).side(), Side::Buy);
        // A long row is unchanged: it buys, with or without a sell target.
        let long_sell_target = TicketInputs {
            target: Some(target(Some(Side::Sell), "500000", (0, "0"), (0, "0"))),
            ..buy_target()
        };
        let t = Ticket::open(TicketKind::Open, "600519", long_sell_target);
        assert_eq!(
            (t.side(), t.view().short, t.view().base, t.view().pct_off),
            (Side::Buy, None, None, Some(PctOff::NoBuyTarget))
        );
    }

    #[test]
    fn the_open_window_of_a_short_position_sells_more() {
        // 350 short, no target: a sell in whole lots at the mark, no cap, no cash check, no T+1; no
        // base without a sell target.
        let mut t = Ticket::open(
            TicketKind::Open,
            "600519",
            TicketInputs {
                cash: Some(cash("0")),
                ..short_350()
            },
        );
        let v = t.view();
        assert_eq!(
            (t.kind(), t.side(), v.side, v.short),
            (TicketKind::Open, Side::Sell, Side::Sell, Some(ShortMove::Add))
        );
        assert_eq!((v.cap, v.odd_lot, v.t1_unconfirmed, v.clamped), (None, 0, false, false));
        assert_eq!(
            (v.base, v.pct_off, v.pct_enabled()),
            (None, Some(PctOff::NoSellTarget), false)
        );
        t.shortcut(50);
        assert_eq!((t.view().confirm, fields(&t)), (Err(Blocked::NoBase), ("—", "—", "50")));
        t.set_qty_text("20");
        let v = t.view();
        assert_eq!(
            (v.shares, v.clamped, v.cash, v.confirm),
            (Some(2_000), false, None, Ok(())),
            "no cap and no cash check on a sell"
        );
        assert_eq!(
            t.order().unwrap(),
            NewOrderRequest::limit(None, "600519", Side::Sell, px("1710.00"), 2_000).with_tif(TimeInForce::Day)
        );
        t.set_qty_text("1.5");
        assert_eq!(
            t.view().input_error,
            Some(InputError::Field(FieldError::Lots)),
            "whole lots only"
        );
        t.set_amount_text("200000");
        assert_eq!((fields(&t), t.view().shares), (("200000", "2", "—"), Some(200)));
        // Without the targets answer the percentage is off for that reason.
        let t = Ticket::open(
            TicketKind::Open,
            "600519",
            TicketInputs {
                targets_known: false,
                ..short_350()
            },
        );
        assert_eq!(
            (t.side(), t.view().pct_off, t.view().t1_unconfirmed),
            (Side::Sell, Some(PctOff::NoTargets), false)
        );
        // A buy target is not the window's side: no base either.
        let buy = TicketInputs {
            target: Some(target(Some(Side::Buy), "3000000", (1_000, "1705000"), (200, "342400"))),
            ..short_350()
        };
        let t = Ticket::open(TicketKind::Open, "600519", buy);
        assert_eq!(
            (t.side(), t.view().base, t.view().pct_off),
            (Side::Sell, None, Some(PctOff::NoSellTarget))
        );
    }

    #[test]
    fn a_sell_target_is_the_base_of_an_open_window_that_sells() {
        // A sell target of 1,000,000.00 with 200 sold for 342,400.00 and 300 working at 1,712.00
        // (example 10): the gap after the working sells, 144,000.00, is the base.
        let sell = TicketInputs {
            target: Some(target(Some(Side::Sell), "1000000", (0, "0"), (200, "342400"))),
            sell: working(300, "513600"),
            ..short_350()
        };
        let mut t = Ticket::open(TicketKind::Open, "600519", sell.clone());
        let v = t.view();
        assert_eq!(
            (v.side, v.short, v.base, v.base_marked, v.pct_off, v.progress_text()),
            (
                Side::Sell,
                Some(ShortMove::Add),
                Some(amt("144000")),
                true,
                None,
                "34.24%*".to_string()
            )
        );
        t.shortcut(100);
        assert_eq!(
            (fields(&t), t.view().shares, t.view().clamped, t.view().cash),
            (("171,000.00", "1", "100"), Some(100), false, None)
        );
        assert_eq!(line(&t), ["171,000.00", "118.75%*", "2.86%"]);
        // A flat row with that target opens a short position on the same base.
        let t = Ticket::open(
            TicketKind::Open,
            "600519",
            TicketInputs {
                qty: 0,
                q_open: 0,
                ..sell
            },
        );
        assert_eq!(
            (t.side(), t.view().short, t.view().base, t.view().cap),
            (Side::Sell, Some(ShortMove::Open), Some(amt("144000")), None)
        );
    }

    #[test]
    fn a_sell_target_with_working_sells() {
        // 2,000 carried in, 200 sold for 342,400.00 today, 300 working at 1,712.00, sell 1,000,000.00.
        let inputs = TicketInputs {
            target: Some(target(Some(Side::Sell), "1000000", (0, "0"), (200, "342400"))),
            sell: working(300, "513600"),
            qty: 1_800,
            ..buy_target()
        };
        let mut t = Ticket::open(TicketKind::Close, "600519", inputs);
        let v = t.view();
        assert_eq!(
            (
                v.side,
                v.progress_text(),
                v.base,
                v.base_marked,
                v.cap,
                v.t1_unconfirmed
            ),
            (
                Side::Sell,
                "34.24%*".to_string(),
                Some(amt("144000")),
                true,
                Some(1_500),
                false
            )
        );
        assert_eq!((v.same.shares, v.opposite.shares), (300, 0));
        t.shortcut(100);
        assert_eq!(
            (fields(&t), t.view().shares, t.view().clamped),
            (("171,000.00", "1", "100"), Some(100), false)
        );
        assert_eq!(line(&t), ["171,000.00", "118.75%*", "2.86%"]);
        assert!(t.view().over_gap());
        // More than may be sold is cut to it.
        t.set_qty_text("20");
        assert_eq!(
            (fields(&t), t.view().shares, t.view().clamped),
            (("2,565,000.00", "20", "1781.25"), Some(1_500), true)
        );
    }

    #[test]
    fn a_close_without_a_sell_target_takes_the_sellable_value() {
        // A buy target, 200 sold today and 300 shares working on the sell side: 1,500 may be sold.
        let inputs = TicketInputs {
            sell: working(300, "513600"),
            buy: working(100, "171000"),
            ..buy_target()
        };
        let mut t = Ticket::open(TicketKind::Close, "600519", inputs.clone());
        let v = t.view();
        assert_eq!(
            (v.cap, v.base, v.base_marked, v.pct_off),
            (Some(1_500), Some(amt("2565000")), true, None)
        );
        assert_eq!(
            (v.progress, v.target.unwrap().star()),
            (Some((4_542, false)), true),
            "the buy target's star is not the close window's"
        );
        t.shortcut(100);
        assert_eq!(
            (fields(&t), line(&t)),
            (
                ("2,565,000.00", "15", "100"),
                ["2,565,000.00".to_string(), "100.00%*".to_string(), "42.84%".to_string()]
            )
        );
        // Selling never meets the cash check.
        let poor = TicketInputs {
            cash: Some(cash("0")),
            ..inputs.clone()
        };
        t.update_inputs(poor);
        assert_eq!((t.view().cash, t.view().confirm), (None, Ok(())));
        // Nothing left to sell: 1,800 shares working against 1,800 sellable.
        let all_working = TicketInputs {
            sell: working(1_800, "3078000"),
            ..inputs
        };
        assert_eq!(all_working.sell_cap(), 0);
        t.update_inputs(all_working);
        assert_eq!(
            (t.view().cap, t.view().base, t.view().confirm),
            (Some(0), Some(Amount::ZERO), Err(Blocked::NothingToSell))
        );
        assert_eq!(t.order(), None);
    }

    #[test]
    fn an_odd_lot_sells_in_one_go() {
        // 150 shares transferred in, nothing sold or working.
        let inputs = TicketInputs {
            target: Some(target(None, "0", (0, "0"), (0, "0"))),
            qty: 150,
            q_open: 150,
            ..buy_target()
        };
        let mut t = Ticket::open(TicketKind::Close, "600519", inputs);
        assert_eq!(
            (t.view().cap, t.view().base, t.view().base_marked),
            (Some(150), Some(amt("256500")), false)
        );
        t.shortcut(100);
        assert_eq!(
            (fields(&t), t.view().shares, t.view().clamped),
            (("256,500.00", "1.5", "100"), Some(150), true)
        );
        assert_eq!(line(&t), ["256,500.00", "100.00%", "4.28%"]);
        let req = t.order().unwrap();
        assert_eq!((req.side, req.qty, req.price), (Side::Sell, 150, px("1710.00")));
        t.set_qty_text("1.5");
        assert_eq!((t.view().shares, t.view().input_error), (Some(150), None));
    }

    #[test]
    fn the_evening_cap_and_the_cap_without_targets() {
        // In the evening the row carries tomorrow's target and zero totals: today's sells are not
        // taken off, so the cap is what the opening quantity allows.
        let mut tomorrow = target(Some(Side::Sell), "500000", (0, "0"), (0, "0"));
        tomorrow.trading_day = DAY + 1;
        tomorrow.legs_day = 0;
        let inputs = TicketInputs {
            target: Some(tomorrow),
            ..buy_target()
        };
        assert_eq!(inputs.sell_cap(), 2_000);
        let t = Ticket::open(TicketKind::Close, "600519", inputs);
        assert_eq!(
            (t.view().cap, t.view().target_day, t.view().base),
            (Some(2_000), Some(DAY + 1), Some(amt("500000")))
        );
        // Without the targets answer: the quantity less the working sells, not confirmed.
        let unknown = TicketInputs {
            targets_known: false,
            sell: working(300, "513600"),
            ..buy_target()
        };
        let t = Ticket::open(TicketKind::Close, "600519", unknown);
        let v = t.view();
        assert_eq!(
            (v.cap, v.t1_unconfirmed, v.target, v.progress, v.target_day),
            (Some(2_500), true, None, None, None)
        );
        assert_eq!((v.base, v.pct_off), (Some(amt("4275000")), None));
    }

    #[test]
    fn the_cash_check_warns_buys_only() {
        let (r, u) = (amt("1000000"), amt("342000"));
        let c = cash("1000000");
        assert_eq!(available(Some(&c), Amount::ZERO), Some((r, r)));
        assert_eq!(available(Some(&c), u), Some((r, amt("658000"))));
        assert_eq!(available(Some(&cash("100")), u), Some((amt("100"), Amount::ZERO)));
        assert_eq!(
            available(
                Some(&CashSnapshot {
                    ccy: Ccy::USD,
                    ..c.clone()
                }),
                u
            ),
            None
        );
        assert_eq!(available(None, u), None);

        let w = cash_warning(Side::Buy, amt("1368000"), Some((r, r))).unwrap();
        assert_eq!((w.avail, w.avail_safe, w.reduced()), (r, r, false));
        let w = cash_warning(Side::Buy, amt("684000"), Some((r, amt("658000")))).unwrap();
        assert_eq!((w.avail, w.avail_safe, w.reduced()), (r, amt("658000"), true));
        assert_eq!(cash_warning(Side::Buy, amt("600000"), Some((r, amt("658000")))), None);
        assert_eq!(
            cash_warning(Side::Buy, amt("658000"), Some((r, amt("658000")))),
            None,
            "up to the cash is fine"
        );
        assert!(cash_warning(Side::Buy, amt("100"), Some((Amount::ZERO, Amount::ZERO))).is_some());
        assert_eq!(cash_warning(Side::Buy, amt("100"), None), None, "no cash answer");
        assert_eq!(
            cash_warning(Side::Sell, amt("100000000"), Some((Amount::ZERO, Amount::ZERO))),
            None
        );

        // In the window: 4 lots at 1,710.00 against 1,000,000.00 less 342,000.00 unreported.
        let inputs = TicketInputs {
            cash: Some(c),
            unreported_buys: u,
            ..buy_target_working()
        };
        let mut t = Ticket::open(TicketKind::Open, "600519", inputs.clone());
        t.shortcut(50);
        assert_eq!(
            (t.view().cash, t.view().confirm),
            (
                Some(CashWarning {
                    avail: r,
                    avail_safe: amt("658000")
                }),
                Ok(())
            )
        );
        assert!(t.order().is_some(), "the warning does not block");
        t.set_qty_text("3");
        assert_eq!(t.view().cash, None);
        // Without the cash answer nothing is checked.
        t.update_inputs(TicketInputs { cash: None, ..inputs });
        t.shortcut(100);
        assert_eq!((t.view().cash, t.view().confirm), (None, Ok(())));
    }

    #[test]
    fn confirm_sends_a_day_limit_order() {
        let mut t = Ticket::open(TicketKind::Open, "600519", buy_target());
        t.shortcut(50);
        let req = t.order().unwrap();
        assert_eq!(
            req,
            NewOrderRequest::limit(None, "600519", Side::Buy, Price::new(171_000, 2).unwrap(), 500)
                .with_tif(TimeInForce::Day)
        );
        assert_eq!(
            (req.market, req.ord_type, req.tif),
            (None, OrdType::Limit, TimeInForce::Day)
        );
        // A price typed without decimals goes out with two.
        t.set_price_text("1700");
        t.set_qty_text("2");
        let req = t.order().unwrap();
        assert_eq!((req.price.mantissa, req.price.scale, req.qty), (170_000, 2, 200));
        // A three-decimal price goes out as it is, in whole lots.
        let mut t = Ticket::open(
            TicketKind::Open,
            "510300",
            TicketInputs {
                latest: Some(px("3.912")),
                ..buy_target()
            },
        );
        t.set_amount_text("100000");
        let req = t.order().unwrap();
        assert_eq!(
            (req.symbol.as_str(), req.price, req.qty),
            ("510300", px("3.912"), 25_600)
        );
        assert_eq!(TicketKind::Open.side_for(2_800, None), Side::Buy);
        assert_eq!(TicketKind::Close.side_for(2_800, None), Side::Sell);
    }

    #[test]
    fn orders_beyond_the_risk_plan_are_flagged_and_still_go_out() {
        use crate::model::risk::tests::{plan, DAY as RISK_DAY};
        use crate::model::risk::ticket_risk;

        // The worked example's plan: 90,000.00 left of the CNY limit; 600519 2,300 now, 300 buying
        // against an upper level of 3,000, a lower level of 1,000 and 2,000 sellable (T+1).
        let mut p = plan(RISK_DAY, true);
        let risk = ticket_risk(&p, Market::CnA, "600519");
        let mut t = Ticket::open(
            TicketKind::Open,
            "600519",
            TicketInputs {
                risk: risk.clone(),
                ..buy_target()
            },
        );
        assert!(t.view().risk.is_empty(), "nothing typed, nothing flagged");
        t.shortcut(50);
        let v = t.view();
        assert_eq!(
            (v.shares, v.amount, v.confirm),
            (Some(500), Some(amt("855000")), Ok(()))
        );
        assert_eq!(
            v.risk,
            [
                RiskWarning::DayLimit {
                    remaining: amt("90000")
                },
                RiskWarning::AboveUpper { buyable: 400 }
            ]
        );
        assert!(!v.risk_shadow);
        t.set_qty_text("4");
        assert_eq!(
            t.view().risk,
            [RiskWarning::DayLimit {
                remaining: amt("90000")
            }]
        );
        assert!(t.order().is_some(), "flagged, still sent");
        // Within both.
        p.pools[0].remaining = amt("1000000");
        t.update_inputs(TicketInputs {
            risk: ticket_risk(&p, Market::CnA, "600519"),
            ..buy_target()
        });
        assert!(t.view().risk.is_empty());

        // The close window sells: 2,000 left sellable by T+1 here, 800 by the plan's T+1 figure,
        // 1,300 by the lower level.
        p.symbols
            .iter_mut()
            .filter(|s| s.symbol == "600519")
            .for_each(|s| s.sellable = Some(800));
        let close = TicketInputs {
            target: Some(target(None, "0", (0, "0"), (0, "0"))),
            risk: ticket_risk(&p, Market::CnA, "600519"),
            ..buy_target()
        };
        let mut t = Ticket::open(TicketKind::Close, "600519", close);
        t.set_qty_text("8");
        assert!(t.view().risk.is_empty());
        t.set_qty_text("10");
        assert_eq!(t.view().risk, [RiskWarning::NotSellable { sellable: 800 }]);
        t.set_qty_text("15");
        assert_eq!(
            t.view().risk,
            [
                RiskWarning::BelowLower { by_level: 1_300 },
                RiskWarning::NotSellable { sellable: 800 }
            ]
        );
        // A sell takes nothing of the day's limit.
        p.pools[0].remaining = amt("-1");
        assert!(risk_warnings(
            Side::Sell,
            100,
            amt("171000"),
            ticket_risk(&p, Market::CnA, "600519").as_ref()
        )
        .is_empty());
        assert_eq!(
            risk_warnings(
                Side::Buy,
                100,
                amt("171000"),
                ticket_risk(&p, Market::CnA, "600519").as_ref()
            ),
            [RiskWarning::DayLimit { remaining: amt("-1") }]
        );
        // A symbol the plan does not name: the limit alone. No plan: nothing.
        assert_eq!(
            risk_warnings(
                Side::Buy,
                100,
                amt("850"),
                ticket_risk(&p, Market::CnA, "000001").as_ref()
            ),
            [RiskWarning::DayLimit { remaining: amt("-1") }]
        );
        assert!(risk_warnings(
            Side::Sell,
            100_000,
            amt("1"),
            ticket_risk(&p, Market::CnA, "000001").as_ref()
        )
        .is_empty());
        assert!(risk_warnings(Side::Buy, 1_000_000, amt("1000000000"), None).is_empty());
        // Shadow mode is said so.
        p.markets
            .iter_mut()
            .for_each(|m| m.mode = kunlun_client::RiskMode::Shadow);
        p.symbols
            .iter_mut()
            .for_each(|s| s.mode = kunlun_client::RiskMode::Shadow);
        let t = Ticket::open(
            TicketKind::Open,
            "600519",
            TicketInputs {
                risk: ticket_risk(&p, Market::CnA, "600519"),
                ..buy_target()
            },
        );
        assert!(t.view().risk_shadow);
    }

    #[test]
    fn the_off_hours_queue_by_the_clock() {
        let at = |day: u64, h: u64, m: u64, s: u64| MON + ((day * 24 + h) * 3_600 + m * 60 + s) * 1_000_000;
        let state = |s: MarketState| Some(s.as_u8());
        assert!(queue_window_by_clock(None, at(0, 9, 28, 59)));
        assert!(!queue_window_by_clock(None, at(0, 9, 29, 0)));
        assert!(
            !queue_window_by_clock(None, at(0, 12, 0, 0)),
            "the midday break goes straight out"
        );
        assert!(!queue_window_by_clock(None, at(0, 14, 54, 59)));
        assert!(queue_window_by_clock(None, at(0, 14, 55, 0)));
        assert!(queue_window_by_clock(None, at(0, 20, 0, 0)));
        assert!(!queue_window_by_clock(None, at(4, 10, 0, 0)), "Friday");
        assert!(queue_window_by_clock(None, at(5, 10, 0, 0)), "Saturday");
        assert!(queue_window_by_clock(None, at(6, 10, 0, 0)), "Sunday");
        // A non-trading day as reported (a holiday) queues; other states leave it to the clock.
        assert!(queue_window_by_clock(state(MarketState::NonTrading), at(0, 10, 0, 0)));
        assert!(!queue_window_by_clock(state(MarketState::Open), at(0, 10, 0, 0)));
        assert!(!queue_window_by_clock(state(MarketState::Closed), at(0, 9, 29, 30)));
        assert!(queue_window_by_clock(state(MarketState::Open), at(5, 10, 0, 0)));
        assert!(!queue_window_by_clock(Some(99), at(0, 10, 0, 0)));
    }
}
