//! A-share rules of the instrument master: boards by code prefix, order sizes by board, price
//! limits and the ex-rights reference price. Pure functions on integer mantissas.
//!
//! # Price limits
//!
//! ```text
//! limit_up   = round_half_up(base × (100 + p) / 100)
//! limit_down = round_half_up(base × (100 − p) / 100), at least one unit of the price scale
//! ```
//!
//! `base` is the day's base price (the previous close; on an ex-date the ex-rights reference
//! price) as a mantissa, `p` the percentage of the board ([`LimitCfg`]); the limits keep the
//! scale of `base` (0.01 for shares). A limit is rounded half up to the price tick, never down
//! for the upper and up for the lower limit.
//!
//! | Board | Limit | Risk warning (ST, *ST) | No limit |
//! |---|---|---|---|
//! | SSE main, SZSE main | `sse_main`, `szse_main` (10 %) | `main_risk_warning` (10 %) | the first `ipo_free_days_main` (5) trading days of a listing |
//! | STAR | `star` (20 %) | as the board | the first `ipo_free_days_star` (5) |
//! | ChiNext | `chinext` (20 %) | as the board | the first `ipo_free_days_chinext` (5) |
//! | BSE | `bse` (30 %) | as the board | the first `ipo_free_days_bse` (1) |
//!
//! # Ex-rights reference price
//!
//! ```text
//! reference = (previous close − cash per share) / (1 + bonus and converted shares per share)
//!           = (10 × close − cash per 10 shares) / (10 + shares per 10 shares)
//! ```
//!
//! rounded half up to the scale of the close. Rights issues are not part of the formula.

use std::cmp::Ordering;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use super::{Board, Flags};
use crate::market::Price;

/// Calendar days after a listing within which [`listing_day_index`] counts trading days.
pub const MAX_LISTING_SPAN_DAYS: i64 = 60;

/// Price limit percentages and the days without a limit after a listing, per board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LimitCfg {
    /// SSE main board (%)
    pub sse_main: u8,
    /// SZSE main board (%)
    pub szse_main: u8,
    /// Risk-warning shares (ST, *ST) of the SSE and SZSE main boards (%)
    pub main_risk_warning: u8,
    /// STAR market (%)
    pub star: u8,
    /// ChiNext (%)
    pub chinext: u8,
    /// Beijing Stock Exchange (%)
    pub bse: u8,
    /// Trading days without a limit after a listing on the main boards
    pub ipo_free_days_main: u32,
    /// Trading days without a limit after a listing on STAR
    pub ipo_free_days_star: u32,
    /// Trading days without a limit after a listing on ChiNext
    pub ipo_free_days_chinext: u32,
    /// Trading days without a limit after a listing on BSE
    pub ipo_free_days_bse: u32,
}

impl Default for LimitCfg {
    fn default() -> Self {
        Self {
            sse_main: 10,
            szse_main: 10,
            main_risk_warning: 10,
            star: 20,
            chinext: 20,
            bse: 30,
            ipo_free_days_main: 5,
            ipo_free_days_star: 5,
            ipo_free_days_chinext: 5,
            ipo_free_days_bse: 1,
        }
    }
}

impl LimitCfg {
    /// The limit percentage of a share of `board` with `flags`.
    pub fn pct(&self, board: Board, flags: Flags) -> u8 {
        let main = |p: u8| {
            if flags.contains(Flags::RISK_WARNING) {
                self.main_risk_warning
            } else {
                p
            }
        };
        match board {
            Board::SseMain => main(self.sse_main),
            Board::SzseMain => main(self.szse_main),
            Board::Star => self.star,
            Board::Chinext => self.chinext,
            Board::Bse => self.bse,
        }
    }

    /// Trading days without a limit after a listing on `board`.
    pub fn ipo_free_days(&self, board: Board) -> u32 {
        match board {
            Board::SseMain | Board::SzseMain => self.ipo_free_days_main,
            Board::Star => self.ipo_free_days_star,
            Board::Chinext => self.ipo_free_days_chinext,
            Board::Bse => self.ipo_free_days_bse,
        }
    }

    /// Every percentage between 1 and 99.
    pub fn validate(&self) -> Result<(), String> {
        let pcts = [
            ("sse_main", self.sse_main),
            ("szse_main", self.szse_main),
            ("main_risk_warning", self.main_risk_warning),
            ("star", self.star),
            ("chinext", self.chinext),
            ("bse", self.bse),
        ];
        match pcts.iter().find(|(_, p)| !(1..=99).contains(p)) {
            Some((name, p)) => Err(format!("{name} = {p} must be a percentage from 1 to 99")),
            None => Ok(()),
        }
    }
}

/// The board of a six-digit code by its prefix: 600, 601, 603, 605 SSE main; 688, 689 STAR;
/// 000, 001, 002, 003 SZSE main; 300, 301, 302 ChiNext; 920 BSE. `None` for anything else (B
/// shares, funds, bonds, old BSE codes).
///
/// ```
/// use kunlun_common::instrument::{ board_of, Board };
///
/// assert_eq!(board_of("600519"), Some(Board::SseMain));
/// assert_eq!(board_of("920002"), Some(Board::Bse));
/// assert_eq!(board_of("510300"), None);
/// ```
pub fn board_of(symbol: &str) -> Option<Board> {
    let b = symbol.as_bytes();
    if b.len() != 6 || !b.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(match &b[..3] {
        b"600" | b"601" | b"603" | b"605" => Board::SseMain,
        b"688" | b"689" => Board::Star,
        b"000" | b"001" | b"002" | b"003" => Board::SzseMain,
        b"300" | b"301" | b"302" => Board::Chinext,
        b"920" => Board::Bse,
        _ => {
            return None;
        }
    })
}

/// `n / d` rounded half up (towards positive infinity at exactly one half); `d` must be positive.
pub fn round_half_up_div(n: i128, d: i128) -> i128 {
    (2 * n + d).div_euclid(2 * d)
}

/// The price limits of a share on one day as `(limit_up, limit_down, pct)` mantissas of the
/// scale of `base_m`; `None` when the share has no limit that day.
///
/// `ipo_day_index` is the trading day of the listing the day is (1 on the listing day, see
/// [`listing_day_index`]); `None` when the share is not newly listed or its listing date is not
/// known. A share within the first [`LimitCfg::ipo_free_days`] of its listing has no limit, and
/// neither has a base that is not positive. The lower limit is at least 1.
pub fn limits_m(
    board: Board,
    flags: Flags,
    ipo_day_index: Option<u32>,
    base_m: i64,
    cfg: &LimitCfg,
) -> Option<(i64, i64, u8)> {
    if ipo_day_index.is_some_and(|i| i >= 1 && i <= cfg.ipo_free_days(board)) || base_m <= 0 {
        return None;
    }
    let pct = cfg.pct(board, flags);
    let base = i128::from(base_m);
    let p = i128::from(pct);
    let up = round_half_up_div(base * (100 + p), 100);
    let down = round_half_up_div(base * (100 - p), 100).max(1);
    Some((i64::try_from(up).ok()?, i64::try_from(down).ok()?, pct))
}

/// The ex-rights (ex-dividend) reference price of a share whose previous close is `base_m`
/// (scale `px_scale`) on a day it pays `cash_per_10` CNY (before tax) and gives
/// `shares_per_10` bonus and converted shares for every 10 shares; rounded half up to
/// `px_scale`. `None` when a value is negative, the result is not positive, or the arithmetic
/// overflows.
///
/// ```
/// use kunlun_common::instrument::reference_price_m;
/// use kunlun_common::market::Price;
///
/// // 72.64, 1 CNY per 10 shares: 72.54.
/// let cash = Price::new(1, 0).unwrap();
/// assert_eq!(reference_price_m(7_264, 2, cash, Price::ZERO), Some(7_254));
/// ```
pub fn reference_price_m(base_m: i64, px_scale: u8, cash_per_10: Price, shares_per_10: Price) -> Option<i64> {
    if base_m <= 0 || cash_per_10.mantissa < 0 || shares_per_10.mantissa < 0 {
        return None;
    }
    let pow = |s: u8| 10i128.checked_pow(u32::from(s));
    let (s, sc, ss) = (pow(px_scale)?, pow(cash_per_10.scale)?, pow(shares_per_10.scale)?);
    let num = i128::from(base_m)
        .checked_mul(10)?
        .checked_mul(sc)?
        .checked_sub(i128::from(cash_per_10.mantissa).checked_mul(s)?)?
        .checked_mul(ss)?;
    let den = ss
        .checked_mul(10)?
        .checked_add(i128::from(shares_per_10.mantissa))?
        .checked_mul(sc)?;
    if num <= 0 || den <= 0 {
        return None;
    }
    i64::try_from(round_half_up_div(num, den)).ok().filter(|v| *v > 0)
}

/// Which trading day of its listing `day` is: 1 on `list_date`, counting the trading days from
/// `list_date` to `day`. `None` before the listing, or more than [`MAX_LISTING_SPAN_DAYS`]
/// calendar days after it (long past any day without a limit).
pub fn listing_day_index(
    list_date: NaiveDate,
    day: NaiveDate,
    is_trading_day: &dyn Fn(NaiveDate) -> bool,
) -> Option<u32> {
    let span = (day - list_date).num_days();
    if !(0..=MAX_LISTING_SPAN_DAYS).contains(&span) {
        return None;
    }
    let mut n = 0u32;
    let mut d = list_date;
    loop {
        if d == list_date || is_trading_day(d) {
            n += 1;
        }
        match d.cmp(&day) {
            Ordering::Less => d = d.succ_opt()?,
            _ => {
                return Some(n);
            }
        }
    }
}

/// Smallest order (shares) and the step above it on `board`: 100 by 100 on the main boards and
/// ChiNext, 200 by 1 on STAR, 100 by 1 on BSE.
pub const fn order_sizes(board: Board) -> (u32, u32) {
    match board {
        Board::SseMain | Board::SzseMain | Board::Chinext => (100, 100),
        Board::Star => (200, 1),
        Board::Bse => (100, 1),
    }
}
