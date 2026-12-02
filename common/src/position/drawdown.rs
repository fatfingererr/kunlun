//! Maximum drawdown and recovery factor of a node's P&L to date.
//!
//! The series of a node (position track, account, fund, or total, per market and currency) is its
//! P&L to date `S = cum_realized + unrealized`, fee and tax included, marked to market. Its
//! drawdown is measured over a window ([`DrawdownWindow`]):
//!
//! | Field | Symbol | Meaning |
//! |---|---|---|
//! | `since_day` | | trading day (`YYYYMMDD`) the window started |
//! | `base` | `B` | `S` when the window started |
//! | `peak` | `P` | highest `S` of the window, `base` included |
//! | `mdd` | `M` | largest fall from the peak, `max(P − S)`; never below zero |
//!
//! A position track's window is its round: it starts when the position leaves zero and ends when
//! the position is back at zero. An account's, a fund's, and the total's window starts at its
//! first close and never ends. A window takes points at the close of every trading day (the close
//! frozen at the rollover) and at the end of a round; a read at a price of the moment extends it
//! without changing it:
//!
//! ```text
//! point S          P = max(P, S)           M = max(M, P − S)
//! extreme S_adv                            M = max(M, P − S_adv)
//! read S_now       P_now = max(P, S_now)   M_now = max(M, P_now − S_now)   R_now = S_now − B
//! ```
//!
//! An existing window takes the adverse extreme of the trading day (`S_adv`) before the point of
//! its close: the P&L to date of a long position at the day's low, of a short one at the day's
//! high, with the position held at the close. It can deepen the drawdown and never raises the
//! peak ([`DrawdownWindow::extreme`]). The adverse value of an account, a fund, or the total is
//! the sum of its tracks' adverse values, a track without a price range and a flat one counting at
//! their close.
//!
//! The position service and its clients apply the same functions, so at the same price they show
//! the same figures. `R` is the P&L of the window: the round's P&L for a position track, the P&L
//! since the start day for the other nodes.
//!
//! # Position tracks
//!
//! [`DrawdownTrack`] holds the window of a track's running round and the round that ended on the
//! track's trading day:
//!
//! | Event | Effect |
//! |---|---|
//! | the position leaves zero: an opening fill, the opening part of a fill that crosses zero, lots booked without a fill | a window starts at `S` before the opening part ([`DrawdownTrack::open`]) |
//! | the adverse extreme of the trading day, before its close | the running window takes `S_adv` without changing its peak; a track without a window takes none ([`DrawdownTrack::extreme_point`]) |
//! | the close of the trading day | the running window takes the close; a held position without a window starts one at the close ([`DrawdownTrack::close_point`]) |
//! | the position is back at zero: a closing fill, the closing part of a fill that crosses zero, a recall | the window takes `S` after the close and ends; its drawdown and its P&L `S − B` stay as the round that ended ([`DrawdownTrack::end_round`]) |
//! | the rollover | the round that ended is cleared ([`DrawdownTrack::roll`]) |
//!
//! A fill that crosses zero ends the round with its closing part and starts the next one at the
//! `S` between the two parts.
//!
//! # Display
//!
//! | Figure | Value |
//! |---|---|
//! | max drawdown | `M_now ÷ capital` in basis points, rounded half away from zero ([`mdd_bp`]); none without a capital above zero |
//! | recovery factor | `R_now ÷ M_now` in hundredths, rounded half away from zero ([`recovery_centi`]); 0 when `M_now` is zero |
//!
//! The capital is the account's net cash allocations in the row's currency (its deposits), their
//! sum for a fund or the total. A max drawdown that rounds to 0 basis points shows a recovery
//! factor of 0 as well; without a capital only an `M_now` of zero does ([`shown_recovery_centi`],
//! [`DrawdownShown`]). Both figures show with two decimals ([`bp_pct_text`], [`centi_text`]), and
//! zero never shows as `-0.00`. Every computation is integer arithmetic on [`Amount`]s.

use serde::{Deserialize, Serialize};

use super::types::Amount;

/// Drawdown window of one node: its start, the P&L to date at the start, the highest P&L to date
/// and the largest fall from it, up to the last point applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrawdownWindow {
    /// Trading day (`YYYYMMDD`) the window started.
    pub since_day: u32,
    /// P&L to date when the window started.
    pub base: Amount,
    /// Highest P&L to date of the window, `base` included.
    pub peak: Amount,
    /// Largest fall of the P&L to date from `peak`; never below zero.
    pub mdd: Amount,
}

/// The round of a position track that ended on its trading day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrawdownEnded {
    /// Max drawdown of the round, its end included.
    pub mdd: Amount,
    /// P&L of the round: the P&L to date at its end minus the one at its start.
    pub pnl: Amount,
}

/// A window read at the P&L to date of the moment: the window's figures with that point
/// included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrawdownNow {
    /// Highest P&L to date, the point included.
    pub peak: Amount,
    /// Max drawdown, the point included.
    pub mdd: Amount,
    /// P&L of the window: the P&L to date of the moment minus the window's base.
    pub pnl: Amount,
}

impl DrawdownWindow {
    /// A window starting on `day` at the P&L to date `s`: `base = peak = s`, `mdd = 0`.
    pub fn start(day: u32, s: Amount) -> Self {
        DrawdownWindow {
            since_day: day,
            base: s,
            peak: s,
            mdd: Amount::ZERO,
        }
    }

    /// Takes the point `s`: `peak = max(peak, s)`, then `mdd = max(mdd, peak − s)`.
    pub fn point(&mut self, s: Amount) {
        self.peak = self.peak.max(s);
        self.mdd = self.mdd.max(self.peak - s);
    }

    /// The window with the point `s` taken, leaving `self` as it is.
    pub fn with_point(&self, s: Amount) -> Self {
        let mut w = *self;
        w.point(s);
        w
    }

    /// Takes the adverse point `s_adv` (the P&L to date at the adverse extreme of a trading day):
    /// `mdd = max(mdd, peak − s_adv)`; the peak stays.
    pub fn extreme(&mut self, s_adv: Amount) {
        self.mdd = self.mdd.max(self.peak - s_adv);
    }

    /// The window with the adverse point `s_adv` taken, leaving `self` as it is.
    pub fn with_extreme(&self, s_adv: Amount) -> Self {
        let mut w = *self;
        w.extreme(s_adv);
        w
    }

    /// Ends the window at `s`: the point is taken first; the result is the window's drawdown and
    /// its P&L `s − base`.
    pub fn end(mut self, s: Amount) -> DrawdownEnded {
        self.point(s);
        DrawdownEnded {
            mdd: self.mdd,
            pnl: s - self.base,
        }
    }

    /// The window read at `s_now` without changing it: `peak` and `mdd` with the point included,
    /// and the P&L `s_now − base`.
    pub fn at(&self, s_now: Amount) -> DrawdownNow {
        let w = self.with_point(s_now);
        DrawdownNow {
            peak: w.peak,
            mdd: w.mdd,
            pnl: s_now - self.base,
        }
    }

    /// The close of `day` at `s_close` applied to the window of an account, a fund, or the total:
    /// an existing window takes the point, an absent one starts there.
    pub fn apply_close(slot: &mut Option<DrawdownWindow>, day: u32, s_close: Amount) {
        match slot {
            Some(w) => w.point(s_close),
            None => {
                *slot = Some(DrawdownWindow::start(day, s_close));
            }
        }
    }
}

impl DrawdownNow {
    /// What a row shows for this read with the percentage taken over `capital`.
    pub fn shown(&self, capital: Option<Amount>) -> DrawdownShown {
        DrawdownShown::of(self.pnl, self.mdd, capital)
    }
}

/// Drawdown of one position track: the window of its running round and the round that ended on
/// its trading day.
///
/// A held position without a window has not been measured yet: it gets one at its next close. A
/// flat position has no window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrawdownTrack {
    /// Window of the running round; `None` while the position is flat, and for a held position
    /// until its first close.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<DrawdownWindow>,
    /// The round that ended on the track's trading day; `None` when none did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<DrawdownEnded>,
}

impl DrawdownTrack {
    /// The position leaves zero on `day` with the P&L to date `s_before` (before the opening
    /// part): a window starts there.
    pub fn open(&mut self, day: u32, s_before: Amount) {
        self.window = Some(DrawdownWindow::start(day, s_before));
    }

    /// The position is back at zero with the P&L to date `s_end` (after the closing part): the
    /// running window takes the point and ends, and becomes the round that ended. Without a
    /// running window no round that ended is kept.
    pub fn end_round(&mut self, s_end: Amount) {
        self.ended = self.window.take().map(|w| w.end(s_end));
    }

    /// The adverse extreme of the trading day at `s_adv`: the running window takes the adverse
    /// point ([`DrawdownWindow::extreme`]); without a running window nothing changes.
    pub fn extreme_point(&mut self, s_adv: Amount) {
        if let Some(w) = self.window.as_mut() {
            w.extreme(s_adv);
        }
    }

    /// The close of `day` at `s_close`: the running window takes the point; a held position
    /// (`holding`) without a window starts one there.
    pub fn close_point(&mut self, day: u32, s_close: Amount, holding: bool) {
        if self.window.is_some() || holding {
            DrawdownWindow::apply_close(&mut self.window, day, s_close);
        }
    }

    /// The rollover: the round that ended is cleared.
    pub fn roll(&mut self) {
        self.ended = None;
    }

    /// The running window read at `s_now`; `None` without one.
    pub fn at(&self, s_now: Amount) -> Option<DrawdownNow> {
        self.window.map(|w| w.at(s_now))
    }

    /// Whether the track has neither a running window nor a round that ended.
    pub fn is_empty(&self) -> bool {
        self.window.is_none() && self.ended.is_none()
    }
}

/// `num × scale ÷ den` rounded half away from zero; `None` when `den` is not above zero or the
/// product overflows.
fn div_round_half_away(num: i128, scale: i128, den: i128) -> Option<i128> {
    if den <= 0 {
        return None;
    }
    let n = num.checked_mul(scale)?;
    let (q, r) = (n / den, n % den);
    // 2·|r| ≥ den, written without forming 2·|r|.
    let away = r != 0 && r.unsigned_abs() >= den.unsigned_abs() - r.unsigned_abs();
    Some(if away { q + n.signum() } else { q })
}

/// `mdd ÷ capital` in basis points, rounded half away from zero; `None` for a capital not above
/// zero or a result that does not fit `i64`.
pub fn mdd_bp(mdd: Amount, capital: Amount) -> Option<i64> {
    div_round_half_away(mdd.0, 10_000, capital.0).and_then(|bp| i64::try_from(bp).ok())
}

/// `pnl ÷ mdd` in hundredths, rounded half away from zero; 0 when `mdd` is not above zero. A
/// result beyond the `i64` range saturates.
pub fn recovery_centi(pnl: Amount, mdd: Amount) -> i64 {
    if !mdd.is_positive() {
        return 0;
    }
    let saturated = if pnl.is_negative() { i64::MIN } else { i64::MAX };
    match div_round_half_away(pnl.0, 100, mdd.0) {
        Some(c) => i64::try_from(c).unwrap_or(saturated),
        None => saturated,
    }
}

/// The recovery factor a row shows, in hundredths: 0 when the max drawdown shows as 0 basis
/// points (`mdd_bp` of `Some(0)`), otherwise [`recovery_centi`]. Without a percentage (`mdd_bp` of
/// `None`: no capital above zero) only an `mdd` of zero shows 0.
pub fn shown_recovery_centi(pnl: Amount, mdd: Amount, mdd_bp: Option<i64>) -> i64 {
    if mdd_bp == Some(0) {
        0
    } else {
        recovery_centi(pnl, mdd)
    }
}

/// The two drawdown figures of a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrawdownShown {
    /// Max drawdown over the capital in basis points; `None` without a capital above zero.
    pub mdd_bp: Option<i64>,
    /// Recovery factor in hundredths ([`shown_recovery_centi`]).
    pub recovery_centi: i64,
    /// Whether the max drawdown is above zero but rounds to 0 basis points, so that the recovery
    /// factor shows 0.
    pub below_one_bp: bool,
}

impl DrawdownShown {
    /// The figures of a window P&L `pnl` and a max drawdown `mdd`, the percentage taken over
    /// `capital`.
    pub fn of(pnl: Amount, mdd: Amount, capital: Option<Amount>) -> Self {
        let bp = capital.and_then(|c| mdd_bp(mdd, c));
        DrawdownShown {
            mdd_bp: bp,
            recovery_centi: shown_recovery_centi(pnl, mdd, bp),
            below_one_bp: bp == Some(0) && mdd.is_positive(),
        }
    }
}

/// Basis points as a percentage with two decimals: `65` → `0.65%`, `-5042` → `-50.42%`.
pub fn bp_pct_text(bp: i64) -> String {
    format!("{}%", hundredths_text(bp))
}

/// Hundredths with two decimals: `-16` → `-0.16`, `166667` → `1666.67`, `0` → `0.00`.
pub fn centi_text(centi: i64) -> String {
    hundredths_text(centi)
}

fn hundredths_text(v: i64) -> String {
    let sign = if v < 0 { "-" } else { "" };
    let abs = v.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> Amount {
        s.parse().unwrap()
    }

    fn w(since_day: u32, base: &str, peak: &str, mdd: &str) -> DrawdownWindow {
        DrawdownWindow {
            since_day,
            base: a(base),
            peak: a(peak),
            mdd: a(mdd),
        }
    }

    /// The shown texts: max drawdown (`—` without a percentage) and recovery factor.
    fn texts(s: DrawdownShown) -> (String, String) {
        (
            s.mdd_bp.map_or_else(|| "—".to_string(), bp_pct_text),
            centi_text(s.recovery_centi),
        )
    }

    const D1: u32 = 20261113;
    const D2: u32 = 20261114;
    const D3: u32 = 20261115;
    const D4: u32 = 20261116;
    const D5: u32 = 20261117;
    const D6: u32 = 20261118;
    const D7: u32 = 20261119;

    /// Deposits of the worked example's account, whose position bought 10,000 at 10.00 on D1, sold
    /// half on D4 and the rest on D7, and bought 3,000 again on D7.
    fn capital() -> Option<Amount> {
        Some(a("1000000"))
    }

    /// The track after the closes of D1–D5.
    fn track_after_d5() -> DrawdownTrack {
        let mut t = DrawdownTrack::default();
        t.open(D1, Amount::ZERO);
        for (day, s) in [
            (D1, "1990"),
            (D2, "4990"),
            (D3, "-1010"),
            (D4, "1959.10"),
            (D5, "5459.10"),
        ] {
            t.close_point(day, a(s), true);
            t.roll();
        }
        t
    }

    #[test]
    fn t1_daily_closes_of_a_position() {
        let mut t = DrawdownTrack::default();
        t.open(D1, Amount::ZERO);
        let want = [
            (D1, "1990", "1990", "0"),
            (D2, "4990", "4990", "0"),
            (D3, "-1010", "4990", "6000"),
            (D4, "1959.10", "4990", "6000"),
            (D5, "5459.10", "5459.10", "6000"),
        ];
        for (day, s, peak, mdd) in want {
            t.close_point(day, a(s), true);
            assert_eq!(t.window, Some(w(D1, "0", peak, mdd)), "close of {day}");
            t.roll();
        }
        let now = t.at(a("5459.10")).unwrap();
        assert_eq!(texts(now.shown(capital())), ("0.60%".into(), "0.91".into()));
    }

    #[test]
    fn t2_taking_profit_is_no_drawdown() {
        // 1,000 bought at 10.00 closes at 12.00; half sold at 12.00 the next day, close 12.00:
        // the P&L to date stays 2,000 although the unrealized part halves.
        let mut t = DrawdownTrack::default();
        t.open(D1, Amount::ZERO);
        t.close_point(D1, a("2000"), true);
        t.close_point(D2, a("2000"), true);
        assert_eq!(t.window, Some(w(D1, "0", "2000", "0")));
    }

    #[test]
    fn t3_reads_during_the_day_leave_the_window_as_it_is() {
        let t = track_after_d5();
        let before = t;
        let reads = [
            ("-40.90", "6000", "0.60%", "-0.01"),
            ("-1040.90", "6500", "0.65%", "-0.16"),
            ("459.10", "6000", "0.60%", "0.08"),
        ];
        for (s, mdd, pct, rf) in reads {
            let now = t.at(a(s)).unwrap();
            assert_eq!((now.peak, now.mdd, now.pnl), (a("5459.10"), a(mdd), a(s)), "{s}");
            assert_eq!(texts(now.shown(capital())), (pct.into(), rf.into()), "{s}");
        }
        assert_eq!(t, before, "a read changes nothing");
        // The close at 9.80 is the official point: the drawdown of 13:00 is not kept.
        let mut t = t;
        t.close_point(D6, a("459.10"), true);
        assert_eq!(t.window, Some(w(D1, "0", "5459.10", "6000")));
    }

    /// The track at the end of D6 and the round ended on D7 at 1,429.10.
    fn track_ended_on_d7() -> DrawdownTrack {
        let mut t = track_after_d5();
        t.close_point(D6, a("459.10"), true);
        t.roll();
        t.end_round(a("1429.10"));
        t
    }

    #[test]
    fn t4_back_at_zero_ends_the_round() {
        let mut t = track_ended_on_d7();
        assert_eq!(t.window, None);
        assert_eq!(
            t.ended,
            Some(DrawdownEnded {
                mdd: a("6000"),
                pnl: a("1429.10")
            })
        );
        let ended = t.ended.unwrap();
        assert_eq!(
            texts(DrawdownShown::of(ended.pnl, ended.mdd, capital())),
            ("0.60%".into(), "0.24".into())
        );
        // The flat row: no window, nothing to read; the close leaves it flat.
        assert_eq!(t.at(a("1429.10")), None);
        t.close_point(D7, a("1429.10"), false);
        assert_eq!(t.window, None);
        t.roll();
        assert_eq!(t, DrawdownTrack::default());
        assert!(t.is_empty());
    }

    #[test]
    fn t5_bought_again_on_the_same_day() {
        let mut t = track_ended_on_d7();
        t.open(D7, a("1429.10"));
        assert_eq!(t.window, Some(w(D7, "1429.10", "1429.10", "0")));
        assert_eq!(
            t.ended.map(|e| e.mdd),
            Some(a("6000")),
            "the round that ended stays until the rollover"
        );
        // Right after the fill the opening fee is a drawdown of 3.03: 0.0303 bp shows 0.00%, and
        // so the recovery factor shows 0.00 instead of -1.00.
        let now = t.at(a("1426.07")).unwrap();
        assert_eq!((now.mdd, now.pnl), (a("3.03"), a("-3.03")));
        let shown = now.shown(capital());
        assert_eq!(texts(shown), ("0.00%".into(), "0.00".into()));
        assert!(shown.below_one_bp);
        assert_eq!(recovery_centi(now.pnl, now.mdd), -100);
        // The close at 10.00.
        t.close_point(D7, a("1126.07"), true);
        assert_eq!(t.window, Some(w(D7, "1429.10", "1429.10", "303.03")));
        let now = t.at(a("1126.07")).unwrap();
        let shown = now.shown(capital());
        assert_eq!(texts(shown), ("0.03%".into(), "-1.00".into()));
        assert!(!shown.below_one_bp);
    }

    #[test]
    fn t6_a_fill_that_crosses_zero() {
        let mut t = DrawdownTrack::default();
        t.open(D1, Amount::ZERO);
        t.close_point(D1, a("499"), true);
        t.roll();
        // The closing part ends the round at -201.98, the opening part starts the next one there.
        t.end_round(a("-201.98"));
        t.open(D2, a("-201.98"));
        let ended = t.ended.unwrap();
        assert_eq!(
            ended,
            DrawdownEnded {
                mdd: a("700.98"),
                pnl: a("-201.98")
            }
        );
        assert_eq!(
            texts(DrawdownShown::of(ended.pnl, ended.mdd, capital())),
            ("0.07%".into(), "-0.29".into())
        );
        assert_eq!(t.window, Some(w(D2, "-201.98", "-201.98", "0")));
        assert_eq!(t.at(a("-203.94")).unwrap().mdd, a("1.96"));
        t.close_point(D2, a("196.06"), true);
        assert_eq!(t.window, Some(w(D2, "-201.98", "196.06", "0")));
    }

    /// A window started at 0 on `D0` that takes `closes`.
    fn series(closes: &[&str]) -> DrawdownWindow {
        let mut slot = None;
        DrawdownWindow::apply_close(&mut slot, 20261112, Amount::ZERO);
        for s in closes {
            DrawdownWindow::apply_close(&mut slot, 20261113, a(s));
        }
        slot.unwrap()
    }

    #[test]
    fn t7_an_account_drawdown_is_not_the_sum_of_its_positions() {
        let pos_a = series(&["3000", "-2000", "1000", "4000"]);
        let pos_b = series(&["-1000", "2500", "-3000", "1000"]);
        let account = series(&["2000", "500", "-2000", "5000"]);
        assert_eq!((pos_a.mdd, pos_b.mdd, account.mdd), (a("5000"), a("5500"), a("4000")));
        let capital = Some(a("2000000"));
        assert_eq!(
            texts(pos_a.at(a("4000")).shown(capital)),
            ("0.25%".into(), "0.80".into())
        );
        assert_eq!(
            texts(pos_b.at(a("1000")).shown(capital)),
            ("0.28%".into(), "0.18".into())
        );
        assert_eq!(
            texts(account.at(a("5000")).shown(capital)),
            ("0.20%".into(), "1.25".into())
        );
    }

    #[test]
    fn t8_the_account_keeps_the_loss_of_a_closed_position() {
        // Position B ends its round on D3 at -3,000 and stays flat.
        let mut b = DrawdownTrack::default();
        b.open(20261112, Amount::ZERO);
        b.close_point(20261113, a("-1000"), true);
        b.close_point(20261114, a("2500"), true);
        b.end_round(a("-3000"));
        assert_eq!(b.ended.map(|e| e.mdd), Some(a("5500")));
        let account = series(&["2000", "500", "-2000", "1000"]);
        assert_eq!(account.mdd, a("4000"));
        assert_eq!(
            texts(account.at(a("1000")).shown(Some(a("2000000")))),
            ("0.20%".into(), "0.25".into())
        );
    }

    #[test]
    fn t9_a_fund_measures_its_own_series() {
        let account2 = series(&["-500", "1500", "2500", "1000"]);
        let fund = series(&["1500", "2000", "500", "6000"]);
        assert_eq!((account2.mdd, fund.mdd), (a("1500"), a("1500")));
        assert_eq!(
            texts(account2.at(a("1000")).shown(Some(a("1000000")))),
            ("0.15%".into(), "0.67".into())
        );
        // The fund's capital is the sum of its accounts'.
        assert_eq!(
            texts(fund.at(a("6000")).shown(Some(a("3000000")))),
            ("0.05%".into(), "4.00".into())
        );
    }

    #[test]
    fn t10_rounding_is_half_away_from_zero() {
        let bp = [
            ("6000", "1000000", Some(60), "0.60%"),
            ("6500", "1000000", Some(65), "0.65%"),
            ("303.03", "1000000", Some(3), "0.03%"),
            ("3.03", "1000000", Some(0), "0.00%"),
            ("50", "1000000", Some(1), "0.01%"),
            ("5500", "2000000", Some(28), "0.28%"),
            ("700.98", "1000000", Some(7), "0.07%"),
            ("6000", "0", None, "—"),
            ("6000", "-1", None, "—"),
        ];
        for (mdd, capital, want, text) in bp {
            let got = mdd_bp(a(mdd), a(capital));
            assert_eq!(got, want, "{mdd} ÷ {capital}");
            assert_eq!(got.map_or_else(|| "—".to_string(), bp_pct_text), text);
        }
        let rf = [
            ("5459.10", "6000", 91, "0.91"),
            ("-40.90", "6000", -1, "-0.01"),
            ("-1040.90", "6500", -16, "-0.16"),
            ("459.10", "6000", 8, "0.08"),
            ("1429.10", "6000", 24, "0.24"),
            ("1126.07", "6000", 19, "0.19"),
            ("-303.03", "303.03", -100, "-1.00"),
            ("-3.03", "3.03", -100, "-1.00"),
            ("50000", "30", 166_667, "1666.67"),
            ("1", "8", 13, "0.13"),
            ("-1", "8", -13, "-0.13"),
            ("-0.24", "100", 0, "0.00"),
            ("-0.004", "1", 0, "0.00"),
            ("123", "0", 0, "0.00"),
            ("-123", "0", 0, "0.00"),
        ];
        for (pnl, mdd, want, text) in rf {
            let got = recovery_centi(a(pnl), a(mdd));
            assert_eq!(got, want, "{pnl} ÷ {mdd}");
            assert_eq!(centi_text(got), text);
        }
        // The two rows where the max drawdown shows 0.00%: the recovery factor shows 0.00 too.
        assert_eq!(
            texts(DrawdownShown::of(a("-3.03"), a("3.03"), Some(a("1000000")))),
            ("0.00%".into(), "0.00".into())
        );
        assert_eq!(
            texts(DrawdownShown::of(a("50000"), a("30"), Some(a("1000000")))),
            ("0.00%".into(), "0.00".into())
        );
        assert_eq!(
            texts(DrawdownShown::of(a("50000"), a("30"), Some(a("100000")))),
            ("0.03%".into(), "1666.67".into())
        );
    }

    #[test]
    fn extreme_values_do_not_overflow() {
        assert_eq!(mdd_bp(Amount::MAX, Amount(1)), None, "the product overflows");
        assert_eq!(
            mdd_bp(Amount(i128::MAX / 10_000), Amount(1)),
            None,
            "the result does not fit i64"
        );
        assert_eq!(mdd_bp(Amount(1), Amount::MAX), Some(0));
        assert_eq!(recovery_centi(Amount::MAX, Amount(1)), i64::MAX);
        assert_eq!(recovery_centi(Amount::MIN, Amount(1)), i64::MIN);
        assert_eq!(recovery_centi(a("1000000000"), Amount(1)), i64::MAX);
        // Halves of a divisor near the i128 bound: 2·|r| would overflow.
        assert_eq!(recovery_centi(Amount(i128::MAX / 200 + 1), Amount::MAX), 1);
        assert_eq!(recovery_centi(Amount(i128::MAX / 200 - 1), Amount::MAX), 0);
        assert_eq!(recovery_centi(-Amount(i128::MAX / 200 + 1), Amount::MAX), -1);
        assert_eq!(centi_text(i64::MIN), "-92233720368547758.08");
        assert_eq!(bp_pct_text(-5042), "-50.42%");
    }

    #[test]
    fn t14_a_held_position_without_a_window_starts_at_its_next_close() {
        let mut t = DrawdownTrack::default();
        assert_eq!(t.at(a("100")), None, "not measured yet");
        // Ending its round before any close keeps no round that ended.
        let mut closed = t;
        closed.end_round(a("80"));
        assert!(closed.is_empty());
        t.close_point(D1, a("100"), true);
        assert_eq!(t.window, Some(w(D1, "100", "100", "0")));
    }

    #[test]
    fn adverse_extremes_deepen_the_drawdown_and_never_raise_the_peak() {
        // 601899 of the dev account: bought from flat on 11-12 (S = 0 before it), then per trading
        // day the P&L to date at the day's low and at the close; the weekends have no range.
        let days: [(u32, Option<&str>, &str); 13] = [
            (20261112, Some("-6117.62"), "-5085.62"),
            (20261113, Some("-20481.07"), "-8637.07"),
            (20261114, None, "-8637.07"),
            (20261115, None, "-8637.07"),
            (20261116, Some("-46038.49"), "-25594.49"),
            (20261117, Some("-71982.42"), "1566.58"),
            (20261118, Some("-204127.04"), "-163987.04"),
            (20261119, Some("-359335.04"), "-249619.04"),
            (20261120, Some("-426235.04"), "-269689.04"),
            (20261121, None, "-269689.04"),
            (20261122, None, "-269689.04"),
            (20261123, Some("-273703.04"), "-198775.04"),
            (20261124, Some("-365542.12"), "-342166.12"),
        ];
        let mut t = DrawdownTrack::default();
        t.open(20261112, Amount::ZERO);
        let mut closes_only = t;
        for (day, adverse, close) in days {
            if let Some(s) = adverse {
                t.extreme_point(a(s));
            }
            t.close_point(day, a(close), true);
            t.roll();
            closes_only.close_point(day, a(close), true);
            closes_only.roll();
        }
        assert_eq!(
            t.window,
            Some(w(20261112, "0", "1566.58", "427801.62")),
            "the low of 11-20 below the peak of 11-17"
        );
        assert_eq!(closes_only.window, Some(w(20261112, "0", "1566.58", "343732.70")));
        // A point above the peak changes nothing; a read keeps the window.
        let before = w(D1, "0", "1566.58", "6117.62");
        let mut x = before;
        x.extreme(a("2000"));
        assert_eq!(x, before, "the peak is never raised by an extreme");
        assert_eq!(before.with_extreme(a("-1000")), w(D1, "0", "1566.58", "6117.62"));
        assert_eq!(before.with_extreme(a("-5000")), w(D1, "0", "1566.58", "6566.58"));
        assert_eq!(before, w(D1, "0", "1566.58", "6117.62"));
        // A held position without a window takes no extreme: its window starts at its close.
        let mut held = DrawdownTrack::default();
        held.extreme_point(a("-500"));
        assert!(held.is_empty());
        held.close_point(D1, a("-100"), true);
        assert_eq!(held.window, Some(w(D1, "-100", "-100", "0")));
        // An extreme equal to the close changes nothing the close does not.
        let mut p = w(D1, "0", "100", "20");
        let mut q = p;
        p.extreme(a("90"));
        p.point(a("90"));
        q.point(a("90"));
        assert_eq!(p, q);
    }

    #[test]
    fn t15_a_close_without_a_price_change_changes_nothing() {
        let mut t = track_after_d5();
        let before = t.window;
        t.close_point(D6, a("5459.10"), true);
        t.close_point(D7, a("5459.10"), true);
        assert_eq!(t.window, before);
    }

    #[test]
    fn t16_the_account_summary() {
        // The account holds the worked example's position only and started at 0.
        let mut acc = series(&["1990", "4990", "-1010", "1959.10", "5459.10", "459.10"]);
        let now = acc.at(a("-1040.90"));
        assert_eq!((now.peak, now.mdd), (a("5459.10"), a("6500")));
        assert_eq!(texts(now.shown(capital())), ("0.65%".into(), "-0.16".into()));
        // The close of D7: the position ended a round and started another; the account goes on.
        acc.point(a("1126.07"));
        assert_eq!(acc.mdd, a("6000"));
        assert_eq!(
            texts(acc.at(a("1126.07")).shown(capital())),
            ("0.60%".into(), "0.19".into())
        );
    }

    #[test]
    fn t17_the_recovery_factor_follows_the_max_drawdown_shown() {
        let cases = [
            ("-3.03", "3.03", Some("1000000"), "0.00%", "0.00"),
            ("-3.03", "3.03", None, "—", "-1.00"),
            ("-3.03", "0", None, "—", "0.00"),
            ("50000", "30", Some("1000000"), "0.00%", "0.00"),
            ("50000", "30", Some("100000"), "0.03%", "1666.67"),
            ("-3.03", "3.03", Some("0"), "—", "-1.00"),
        ];
        for (pnl, mdd, capital, pct, rf) in cases {
            let shown = DrawdownShown::of(a(pnl), a(mdd), capital.map(a));
            assert_eq!(texts(shown), (pct.into(), rf.into()), "{pnl} {mdd} {capital:?}");
            assert_eq!(shown.below_one_bp, pct == "0.00%", "{pnl} {mdd} {capital:?}");
        }
        assert_eq!(shown_recovery_centi(a("-3.03"), a("3.03"), Some(0)), 0);
        assert_eq!(shown_recovery_centi(a("-3.03"), a("3.03"), None), -100);
        assert_eq!(shown_recovery_centi(a("-3.03"), a("3.03"), Some(1)), -100);
        // No drawdown at all: 0.00% and 0.00, nothing rounded away.
        let none = DrawdownShown::of(a("12"), Amount::ZERO, capital());
        assert_eq!(
            (texts(none), none.below_one_bp),
            (("0.00%".into(), "0.00".into()), false)
        );
    }

    #[test]
    fn windows_are_json_with_decimal_amounts() {
        let t = DrawdownTrack {
            window: Some(w(D7, "1429.1", "1429.1", "303.03")),
            ended: Some(DrawdownEnded {
                mdd: a("6000"),
                pnl: a("1429.1"),
            }),
        };
        let v = serde_json::to_value(t).unwrap();
        assert_eq!(
            v,
            serde_json::json!({ "window": { "since_day": D7, "base": "1429.1", "peak": "1429.1", "mdd": "303.03" },
                "ended": { "mdd": "6000", "pnl": "1429.1" } })
        );
        assert_eq!(serde_json::from_value::<DrawdownTrack>(v).unwrap(), t);
        assert_eq!(
            serde_json::to_value(DrawdownTrack::default()).unwrap(),
            serde_json::json!({})
        );
        assert_eq!(
            serde_json::from_value::<DrawdownTrack>(serde_json::json!({})).unwrap(),
            DrawdownTrack::default()
        );
    }
}
