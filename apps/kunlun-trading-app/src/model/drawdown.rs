//! The max drawdown (`最大回撤`) and recovery factor (`恢复因子`) of the positions and of the
//! account, read at the live price for the positions and plan tabs.
//!
//! The position service measures the P&L to date `S` of every position track, and of the account
//! in each market and currency, over a window ([`DrawdownWindow`]): the trading day it started, `S`
//! then (`B`), the highest `S` since (`P`) and the largest fall from it (`M`). Both take `S` at
//! every close and at the end of a round; `M` also takes each day's adverse point before its
//! close, a long position valued at the day's low and a short one at the day's high with the
//! quantity of the close (the account: the sum of its positions there), which leaves `P` as it is.
//! A position's window is its round, from the moment it left zero until it is back at zero; the
//! account's runs from its first close on and never ends. The positions answer brings each
//! position's window with the round that ended on its trading day
//! ([`DrawdownTrack`](kunlun_client::DrawdownTrack), [`PositionRow::drawdown`]), the account PnL
//! answer the account's window in each market and currency ([`AccountWindow`]). In both, `M` also
//! counts today's low or high so far, the server's adverse point of the running day; neither
//! includes the P&L of the moment: the tabs read the window at the P&L to date of the moment,
//! `S_now`, with the service's own function ([`DrawdownWindow::at`]), so at the server's price they
//! show the server's figures:
//!
//! ```text
//! P_now = max(P, S_now)    M_now = max(M, P_now − S_now)    R_now = S_now − B
//! max drawdown     M_now ÷ capital, in basis points    0.65%
//! recovery factor  R_now ÷ M_now, in hundredths        -0.16
//! ```
//!
//! `S_now` of a position is its P&L to date at its mark ([`DayPnl::to_date`]); that of the account
//! the sum over its A-share CNY positions, flat ones included ([`account_to_date`]), read against
//! the window of the account's A-share CNY row. `R_now` is the P&L of the position's round
//! (`本轮盈亏`) and the account's P&L since its start day (`区间盈亏`). The capital is the account's
//! CNY deposits (`初始资金`, the cash answer's `transfers`), for the rows and for the summary alike;
//! a row in another currency has none. Both figures are rounded half away from zero and show with
//! two decimals; a max drawdown that rounds to 0 basis points shows a recovery factor of 0 as
//! well, and without a capital only an `M_now` of zero does ([`DrawdownShown`]).
//!
//! | Row | `最大回撤` | `恢复因子` | Hover of `最大回撤` | Hover of `恢复因子` |
//! |---|---|---|---|---|
//! | a running window ([`DrawdownStatus::Running`]) | `0.65%`, the default colour | `-0.16`, red above zero, green below, the default colour at zero | the high and the P&L of the window now, the max drawdown over the capital; the start day and the max drawdown the server counted (`M`); that the capital is the deposits (on a position's row, not the funds of the row's `%`) | the window's P&L over the max drawdown; for the account, what that P&L is |
//! | `M_now` zero | `0.00%` | `0.00` | as above | as above |
//! | `M_now` above zero, below half a basis point | `0.00%` | `0.00` | as above | the max drawdown and that it is below 0.01% |
//! | a flat position ([`DrawdownStatus::Flat`]) | `0.00%` | `0.00` | the round that ended today, if any | the same |
//! | a held position without a window, the account before its first close ([`DrawdownStatus::Pending`]) | `—` | `—` | that it starts at the next close | |
//! | no drawdown from the server ([`DrawdownStatus::Unknown`]) | `—` | `—` | | |
//! | no capital: no cash answer, deposits not above zero, a row in another currency | `—` | by the amounts, `0.00` for an `M_now` of zero | the max drawdown without the capital | |
//!
//! A position that holds another round after one ended today adds the round that ended to both
//! hovers. The hovers come as lines of figures ([`DrawdownLine`]) that the interface words.

use kunlun_client::{bp_pct_text, centi_text, Amount, Ccy, DrawdownShown, DrawdownWindow, Market};

use super::day_pnl::DayPnl;
use super::positions::PositionRow;

/// Whose drawdown a view shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DrawdownNode {
    /// A position: its window is its round
    #[default]
    Position,
    /// The account in A-shares and CNY: its window runs from its start day
    Account,
}

/// A window read at the P&L to date of now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowRead {
    /// Trading day the window started (`YYYYMMDD`)
    pub since_day: u32,
    /// `B`: the P&L to date when the window started
    pub base: Amount,
    /// `S_now`: the P&L to date now
    pub s_now: Amount,
    /// `P_now`: the highest P&L to date of the window, now included
    pub peak: Amount,
    /// `M`: the max drawdown as the server sent it, with the closes, each day's adverse point and
    /// today's so far
    pub prior_mdd: Amount,
    /// `M_now`: the max drawdown, now included
    pub mdd: Amount,
    /// `R_now = S_now − B`: the P&L of the window
    pub pnl: Amount,
    /// The two figures shown
    pub shown: DrawdownShown,
}

impl WindowRead {
    /// `window` read at `s_now`, the max drawdown taken over `capital`.
    pub fn of(window: &DrawdownWindow, s_now: Amount, capital: Option<Amount>) -> WindowRead {
        let now = window.at(s_now);
        WindowRead {
            since_day: window.since_day,
            base: window.base,
            s_now,
            peak: now.peak,
            prior_mdd: window.mdd,
            mdd: now.mdd,
            pnl: now.pnl,
            shown: now.shown(capital),
        }
    }

    /// The high as a P&L of the window, `P_now − B`.
    pub fn high(&self) -> Amount {
        self.peak - self.base
    }
}

/// The round of a position that ended on its trading day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndedRound {
    /// Its max drawdown, its end included
    pub mdd: Amount,
    /// Its P&L: the P&L to date at its end less the one at its start
    pub pnl: Amount,
    /// Its two figures, the max drawdown taken over the row's capital
    pub shown: DrawdownShown,
}

/// Where a drawdown stands (see the module documentation).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DrawdownStatus {
    /// The server sent none: no answer with drawdowns yet, a server that predates them, or a row
    /// without a position
    #[default]
    Unknown,
    /// Not measured yet: a held position without a window, or the account before its first close;
    /// the window starts at the next close
    Pending,
    /// A flat position: no round running
    Flat,
    /// A running window read now
    Running(WindowRead),
}

/// The account's window as the account PnL answer (query kind 6 with argument 1) brought it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AccountWindow {
    /// No answer with drawdowns: none yet, or a server that predates them
    #[default]
    Unknown,
    /// The window of the answer's A-share CNY row; `None` before the account's first close there
    Known(Option<DrawdownWindow>),
}

/// The max drawdown and recovery factor of a position's row or of the summary, read now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DrawdownView {
    /// A position's or the account's
    pub node: DrawdownNode,
    /// Where it stands
    pub status: DrawdownStatus,
    /// The capital the max drawdown is taken over (`初始资金`); `None` without a cash answer and for
    /// a row in another currency
    pub capital: Option<Amount>,
    /// The round that ended on the trading day (a position's only)
    pub ended: Option<EndedRound>,
}

impl DrawdownView {
    /// The drawdown of `row` read at its P&L to date of now; `deposits` are the account's CNY
    /// deposits, the capital of a CNY row. [`DrawdownStatus::Unknown`] without a position or a
    /// drawdown from the server; otherwise a running window is read, a held position without one
    /// waits for the next close and a flat one has none.
    pub fn of_row(row: &PositionRow, deposits: Option<Amount>) -> DrawdownView {
        let capital = deposits.filter(|_| row.ccy == Ccy::CNY);
        let unknown = DrawdownView {
            node: DrawdownNode::Position,
            capital,
            ..DrawdownView::default()
        };
        let (Some(track), Some(day)) = (row.drawdown, DayPnl::of(row)) else {
            return unknown;
        };
        let status = match track.window {
            Some(w) => DrawdownStatus::Running(WindowRead::of(&w, day.to_date, capital)),
            None if row.qty() != 0 => DrawdownStatus::Pending,
            None => DrawdownStatus::Flat,
        };
        let ended = track.ended.map(|e| EndedRound {
            mdd: e.mdd,
            pnl: e.pnl,
            shown: DrawdownShown::of(e.pnl, e.mdd, capital),
        });
        DrawdownView {
            status,
            ended,
            ..unknown
        }
    }

    /// The account's drawdown: its `window` read at its P&L to date `s_now` ([`account_to_date`]),
    /// the max drawdown taken over `capital`.
    pub fn of_account(window: AccountWindow, s_now: Amount, capital: Option<Amount>) -> DrawdownView {
        let status = match window {
            AccountWindow::Unknown => DrawdownStatus::Unknown,
            AccountWindow::Known(None) => DrawdownStatus::Pending,
            AccountWindow::Known(Some(w)) => DrawdownStatus::Running(WindowRead::of(&w, s_now, capital)),
        };
        DrawdownView {
            node: DrawdownNode::Account,
            status,
            capital,
            ended: None,
        }
    }

    /// The two figures shown: a running window's, `0.00%` and `0.00` for a flat position (no
    /// percentage without a capital); `None` while unknown or not measured yet.
    pub fn shown(&self) -> Option<DrawdownShown> {
        match self.status {
            DrawdownStatus::Unknown | DrawdownStatus::Pending => None,
            DrawdownStatus::Flat => Some(DrawdownShown::of(Amount::ZERO, Amount::ZERO, self.capital)),
            DrawdownStatus::Running(r) => Some(r.shown),
        }
    }

    /// The `最大回撤` cell: the percentage (`0.65%`), in the default colour; its hover the high, the
    /// P&L of the window now and the max drawdown over the capital, the start day and the max
    /// drawdown the server counted, and with a percentage the note on the capital; that the
    /// window starts at the next close; the round that ended today.
    pub fn mdd_cell(&self) -> DrawdownCell {
        let (text, mut hover) = match self.status {
            DrawdownStatus::Unknown => (None, Vec::new()),
            DrawdownStatus::Pending => (None, vec![DrawdownLine::Pending]),
            DrawdownStatus::Flat => (self.shown().and_then(|s| s.mdd_bp).map(bp_pct_text), Vec::new()),
            DrawdownStatus::Running(r) => {
                let bp = r.shown.mdd_bp;
                let mut lines = vec![
                    DrawdownLine::Fall {
                        high: r.high(),
                        now: r.pnl,
                        mdd: r.mdd,
                        over: self.capital.zip(bp),
                    },
                    DrawdownLine::Since {
                        day: r.since_day,
                        prior_mdd: r.prior_mdd,
                    },
                ];
                if bp.is_some() {
                    lines.push(DrawdownLine::CapitalNote);
                }
                (bp.map(bp_pct_text), lines)
            }
        };
        hover.extend(self.ended_line());
        DrawdownCell {
            text,
            tone: DrawdownTone::Default,
            hover,
        }
    }

    /// The `恢复因子` cell: the factor (`-0.16`), red above zero, green below; its hover the
    /// window's P&L over the max drawdown (for the account with what that P&L is), or the max
    /// drawdown below 0.01% that makes it 0; the round that ended today.
    pub fn recovery_cell(&self) -> DrawdownCell {
        let (centi, mut hover) = match self.status {
            DrawdownStatus::Unknown | DrawdownStatus::Pending => (None, Vec::new()),
            DrawdownStatus::Flat => (Some(0), Vec::new()),
            DrawdownStatus::Running(r) => {
                let centi = r.shown.recovery_centi;
                let lines = if r.shown.below_one_bp {
                    vec![DrawdownLine::BelowOneBp { mdd: r.mdd }]
                } else if self.node == DrawdownNode::Account {
                    vec![
                        DrawdownLine::Ratio {
                            node: self.node,
                            pnl: r.pnl,
                            mdd: r.mdd,
                            centi,
                        },
                        DrawdownLine::WindowDef { day: r.since_day },
                    ]
                } else {
                    vec![DrawdownLine::Ratio {
                        node: self.node,
                        pnl: r.pnl,
                        mdd: r.mdd,
                        centi,
                    }]
                };
                (Some(centi), lines)
            }
        };
        hover.extend(self.ended_line());
        DrawdownCell {
            text: centi.map(centi_text),
            tone: DrawdownTone::of(centi.unwrap_or(0)),
            hover,
        }
    }

    /// The hover line of the round that ended today, if any.
    fn ended_line(&self) -> Option<DrawdownLine> {
        self.ended.map(|e| DrawdownLine::Ended {
            mdd_bp: e.shown.mdd_bp,
            centi: e.shown.recovery_centi,
        })
    }
}

/// The account's P&L to date of now: that of its A-share CNY positions, flat ones included, at
/// their marks ([`DayPnl::to_date`]); rows without a position count for nothing.
pub fn account_to_date(rows: &[PositionRow]) -> Amount {
    rows.iter()
        .filter(|r| r.market == Market::CnA && r.ccy == Ccy::CNY)
        .filter_map(DayPnl::of)
        .map(|d| d.to_date)
        .sum()
}

/// How a drawdown figure is coloured.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DrawdownTone {
    /// The default colour
    #[default]
    Default,
    /// Above zero, coloured as a gain (red)
    Gain,
    /// Below zero, coloured as a loss (green)
    Loss,
}

impl DrawdownTone {
    /// The colour of a recovery factor of `centi` hundredths: by its sign, the default at zero.
    pub fn of(centi: i64) -> DrawdownTone {
        match centi.signum() {
            1 => DrawdownTone::Gain,
            -1 => DrawdownTone::Loss,
            _ => DrawdownTone::Default,
        }
    }
}

/// One line of a drawdown cell's hover, as figures; the interface words it. Amounts of the
/// window are P&Ls of the window (less its base).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawdownLine {
    /// `高点 5,459.10 · 当前 -1,040.90 · 回撤 6,500.00 ÷ 1,000,000.00 = 0.65%`: the high and the P&L
    /// of the window now, the max drawdown and, with a percentage, the capital and the basis points
    Fall {
        high: Amount,
        now: Amount,
        mdd: Amount,
        over: Option<(Amount, i64)>,
    },
    /// `起算日 2026-11-19 · 已计入最大回撤 6,000.00`: the start day and the max drawdown the server
    /// counted (`M`)
    Since { day: u32, prior_mdd: Amount },
    /// `分母为初始资金`: the capital is the deposits, as for the `%` beside it on a row and on the
    /// summary
    CapitalNote,
    /// `本轮盈亏 -1,040.90 ÷ 最大回撤 6,500.00 = -0.16` for a position, `区间盈亏 …` for the account:
    /// the window's P&L over the max drawdown, and the factor in hundredths
    Ratio {
        node: DrawdownNode,
        pnl: Amount,
        mdd: Amount,
        centi: i64,
    },
    /// `区间盈亏 = 至今盈亏 – 起算日 2026-11-19 的至今盈亏`: the account's P&L since the start day
    WindowDef { day: u32 },
    /// `最大回撤 3.03 不足 0.01%，恢复因子记为 0.00`: a max drawdown above zero that rounds to 0
    /// basis points
    BelowOneBp { mdd: Amount },
    /// `今日结束的一轮 · 最大回撤 0.60% · 恢复因子 0.24`: the round that ended today; `mdd_bp`
    /// `None` without a percentage
    Ended { mdd_bp: Option<i64>, centi: i64 },
    /// `下次收盘后开始计算`: not measured until the next close
    Pending,
}

/// What a drawdown cell shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrawdownCell {
    /// The figure; `None` shows `—`
    pub text: Option<String>,
    /// Its colour
    pub tone: DrawdownTone,
    /// The hover's lines, in order; none for no hover
    pub hover: Vec<DrawdownLine>,
}

#[cfg(test)]
pub(crate) mod tests {
    use kunlun_client::{CashSnapshot, DrawdownEnded, DrawdownTrack, PositionSnapshot};

    use super::*;
    use crate::model::day_pnl::tests::{row_at, Day, BASE};
    use crate::model::positions::{rows_with, totals, totals_with, LivePrices};

    fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    const D0: u32 = 20_261_112;
    pub(crate) const D1: u32 = 20_261_113;
    const D2: u32 = 20_261_114;
    pub(crate) const D7: u32 = 20_261_119;

    pub(crate) fn window(since_day: u32, base: &str, peak: &str, mdd: &str) -> DrawdownWindow {
        DrawdownWindow {
            since_day,
            base: amt(base),
            peak: amt(peak),
            mdd: amt(mdd),
        }
    }

    pub(crate) fn ended(mdd: &str, pnl: &str) -> Option<DrawdownEnded> {
        Some(DrawdownEnded {
            mdd: amt(mdd),
            pnl: amt(pnl),
        })
    }

    /// The deposits of the worked example's account.
    fn million() -> Option<Amount> {
        Some(amt("1000000"))
    }

    /// The worked example's 600000 on D6: 5,000 held at a cost of 50,005.00 after 1,464.10 realized
    /// on D4, previous close 10.80 (the server marks at it).
    pub(crate) const D6: Day<'static> = Day {
        symbol: "600000",
        q_open: 5_000,
        prev: "10.8",
        open_cost: "50005",
        prior: "1464.1",
        mark: "10.8",
        ..BASE
    };

    /// D7, 09:45: the 5,000 sold at 10.00, fee 5.00 and tax 25.00 (previous close 9.80).
    pub(crate) const D7_SOLD: Day<'static> = Day {
        symbol: "600000",
        q_open: 5_000,
        prev: "9.8",
        open_cost: "50005",
        sells: &[(5_000, "10")],
        fee: "5",
        tax: "25",
        realized: "-35",
        prior: "1464.1",
        mark: "10",
        ..BASE
    };

    /// D7, 10:30: 3,000 bought again at 10.10 with a fee of 3.03; the server marks at 10.10.
    pub(crate) const D7_AGAIN: Day<'static> = Day {
        buys: &[(3_000, "10.1")],
        fee: "8.03",
        mark: "10.1",
        ..D7_SOLD
    };

    /// B.4.4: 1,000 bought at 10.00 with a fee of 1.00 the day before (close 10.50), 3,000 sold at
    /// 9.80 with a fee of 2.94 today, the closing part's 0.98 of it realized.
    const CROSSED: Day<'static> = Day {
        symbol: "600000",
        q_open: 1_000,
        prev: "10.5",
        open_cost: "10001",
        sells: &[(3_000, "9.8")],
        fee: "2.94",
        realized: "-201.98",
        mark: "9.8",
        ..BASE
    };

    /// The row of `day` at the bar `c` (the server's mark without one) with `track` from the server.
    pub(crate) fn row(day: &Day, c: Option<&str>, track: DrawdownTrack) -> PositionRow {
        PositionRow {
            drawdown: Some(track),
            ..row_at(day, c, true)
        }
    }

    pub(crate) fn track(window: Option<DrawdownWindow>, ended: Option<DrawdownEnded>) -> DrawdownTrack {
        DrawdownTrack { window, ended }
    }

    /// The texts of both cells, `—` for none.
    fn texts(v: &DrawdownView) -> (String, String) {
        let text = |c: DrawdownCell| c.text.unwrap_or_else(|| "—".into());
        (text(v.mdd_cell()), text(v.recovery_cell()))
    }

    fn running(v: &DrawdownView) -> WindowRead {
        match v.status {
            DrawdownStatus::Running(r) => r,
            other => panic!("not running: {other:?}"),
        }
    }

    #[test]
    fn a_running_window_is_read_at_the_live_price() {
        // After the close of D5: the round since D1 at 0, high 5,459.10, max drawdown 6,000.00.
        let after_d5 = track(Some(window(D1, "0", "5459.1", "6000")), None);
        let reads = [
            ("9.7", "-40.9", "6000", "0.60%", "-0.01", 60, -1, DrawdownTone::Loss),
            ("9.5", "-1040.9", "6500", "0.65%", "-0.16", 65, -16, DrawdownTone::Loss),
            ("9.8", "459.1", "6000", "0.60%", "0.08", 60, 8, DrawdownTone::Gain),
        ];
        for (c, s, mdd, pct, rf, bp, centi, tone) in reads {
            let r = row(&D6, Some(c), after_d5);
            let v = DrawdownView::of_row(&r, million());
            let read = running(&v);
            assert_eq!(
                (read.s_now, read.pnl, read.peak, read.mdd, read.prior_mdd),
                (amt(s), amt(s), amt("5459.1"), amt(mdd), amt("6000")),
                "at {c}"
            );
            assert_eq!(texts(&v), (pct.to_string(), rf.to_string()), "at {c}");
            // At the same price the server's row shows the same window.
            let server = after_d5.window.unwrap().with_point(amt(s));
            assert_eq!((server.peak, server.mdd), (read.peak, read.mdd));
            let m = v.mdd_cell();
            assert_eq!(m.tone, DrawdownTone::Default, "the max drawdown is never coloured");
            assert_eq!(
                m.hover,
                [
                    DrawdownLine::Fall {
                        high: amt("5459.1"),
                        now: amt(s),
                        mdd: amt(mdd),
                        over: Some((amt("1000000"), bp))
                    },
                    DrawdownLine::Since {
                        day: D1,
                        prior_mdd: amt("6000")
                    },
                    DrawdownLine::CapitalNote,
                ]
            );
            let f = v.recovery_cell();
            assert_eq!(
                (f.tone, f.hover),
                (
                    tone,
                    vec![DrawdownLine::Ratio {
                        node: DrawdownNode::Position,
                        pnl: amt(s),
                        mdd: amt(mdd),
                        centi
                    }]
                )
            );
        }
        // At the server's mark, the close of D5 (10.80): the figures of D5.
        let v = DrawdownView::of_row(&row(&D6, None, after_d5), million());
        assert_eq!(texts(&v), ("0.60%".into(), "0.91".into()));
        assert_eq!(running(&v).high(), amt("5459.1"));
        assert_eq!(v.node, DrawdownNode::Position);
    }

    #[test]
    fn a_flat_row_shows_zero_and_the_round_that_ended_today() {
        // D7 at 09:45: sold out at 1,429.10, the round's max drawdown 6,000.00.
        let sold = track(None, ended("6000", "1429.1"));
        let r = row(&D7_SOLD, None, sold);
        assert_eq!((r.qty(), DayPnl::of(&r).unwrap().to_date), (0, amt("1429.1")));
        let v = DrawdownView::of_row(&r, million());
        assert_eq!(v.status, DrawdownStatus::Flat);
        assert_eq!(texts(&v), ("0.00%".into(), "0.00".into()));
        let line = DrawdownLine::Ended {
            mdd_bp: Some(60),
            centi: 24,
        };
        for cell in [v.mdd_cell(), v.recovery_cell()] {
            assert_eq!((cell.tone, cell.hover), (DrawdownTone::Default, vec![line]));
        }
        // Without a round that ended today: zero, no hover.
        let v = DrawdownView::of_row(&row(&D7_SOLD, None, DrawdownTrack::default()), million());
        assert_eq!(texts(&v), ("0.00%".into(), "0.00".into()));
        assert!(v.mdd_cell().hover.is_empty() && v.recovery_cell().hover.is_empty());
        // Without a capital: no percentage, of the row nor of the round that ended.
        let v = DrawdownView::of_row(&r, None);
        assert_eq!(texts(&v), ("—".into(), "0.00".into()));
        assert_eq!(
            v.recovery_cell().hover,
            [DrawdownLine::Ended {
                mdd_bp: None,
                centi: 24
            }]
        );
    }

    #[test]
    fn a_round_bought_again_on_the_same_day_starts_from_zero() {
        // D7 10:30: the next round starts at 1,429.10, the one before ended at 6,000.00 / 1,429.10.
        let again = track(Some(window(D7, "1429.1", "1429.1", "0")), ended("6000", "1429.1"));
        let at_fill = row(&D7_AGAIN, None, again);
        assert_eq!(
            (at_fill.qty(), DayPnl::of(&at_fill).unwrap().to_date),
            (3_000, amt("1426.07"))
        );
        // The opening fee is a drawdown of 3.03: 0.0303 bp shows 0.00%, and so does the factor.
        let v = DrawdownView::of_row(&at_fill, million());
        let read = running(&v);
        assert_eq!(
            (read.pnl, read.mdd, read.shown.below_one_bp),
            (amt("-3.03"), amt("3.03"), true)
        );
        assert_eq!(texts(&v), ("0.00%".into(), "0.00".into()));
        let ended_line = DrawdownLine::Ended {
            mdd_bp: Some(60),
            centi: 24,
        };
        let f = v.recovery_cell();
        assert_eq!(
            (f.tone, f.hover),
            (
                DrawdownTone::Default,
                vec![DrawdownLine::BelowOneBp { mdd: amt("3.03") }, ended_line]
            )
        );
        // The close at 10.00: 0.03% and -1.00.
        let v = DrawdownView::of_row(&row(&D7_AGAIN, Some("10"), again), million());
        assert_eq!(texts(&v), ("0.03%".into(), "-1.00".into()));
        assert_eq!(
            v.mdd_cell().hover,
            [
                DrawdownLine::Fall {
                    high: Amount::ZERO,
                    now: amt("-303.03"),
                    mdd: amt("303.03"),
                    over: Some((amt("1000000"), 3))
                },
                DrawdownLine::Since {
                    day: D7,
                    prior_mdd: Amount::ZERO
                },
                DrawdownLine::CapitalNote,
                ended_line,
            ]
        );
        let f = v.recovery_cell();
        assert_eq!(
            (f.tone, f.hover),
            (
                DrawdownTone::Loss,
                vec![
                    DrawdownLine::Ratio {
                        node: DrawdownNode::Position,
                        pnl: amt("-303.03"),
                        mdd: amt("303.03"),
                        centi: -100
                    },
                    ended_line
                ]
            )
        );
    }

    #[test]
    fn a_fill_that_crosses_zero_and_a_window_without_a_drawdown() {
        // The closing part ended the round at -201.98 (700.98 / -201.98), the short opened there.
        let crossed = track(Some(window(D2, "-201.98", "-201.98", "0")), ended("700.98", "-201.98"));
        let at_fill = row(&CROSSED, None, crossed);
        assert_eq!(
            (at_fill.qty(), DayPnl::of(&at_fill).unwrap().to_date),
            (-2_000, amt("-203.94"))
        );
        let v = DrawdownView::of_row(&at_fill, million());
        assert_eq!(
            (running(&v).mdd, texts(&v)),
            (amt("1.96"), ("0.00%".into(), "0.00".into()))
        );
        let ended_line = DrawdownLine::Ended {
            mdd_bp: Some(7),
            centi: -29,
        };
        assert_eq!(
            v.recovery_cell().hover,
            [DrawdownLine::BelowOneBp { mdd: amt("1.96") }, ended_line]
        );
        // At 9.60 the short gained: no drawdown at all, 0.00% and 0.00 in the default colour.
        let v = DrawdownView::of_row(&row(&CROSSED, Some("9.6"), crossed), million());
        let read = running(&v);
        assert_eq!(
            (read.s_now, read.pnl, read.mdd, read.shown.below_one_bp),
            (amt("196.06"), amt("398.04"), Amount::ZERO, false)
        );
        assert_eq!(texts(&v), ("0.00%".into(), "0.00".into()));
        let f = v.recovery_cell();
        assert_eq!(
            (f.tone, f.hover),
            (
                DrawdownTone::Default,
                vec![
                    DrawdownLine::Ratio {
                        node: DrawdownNode::Position,
                        pnl: amt("398.04"),
                        mdd: Amount::ZERO,
                        centi: 0
                    },
                    ended_line
                ]
            )
        );
    }

    #[test]
    fn a_held_position_without_a_window_starts_at_the_next_close() {
        let v = DrawdownView::of_row(&row(&D6, Some("9.5"), DrawdownTrack::default()), million());
        assert_eq!((v.status, v.shown()), (DrawdownStatus::Pending, None));
        assert_eq!(texts(&v), ("—".into(), "—".into()));
        let (m, f) = (v.mdd_cell(), v.recovery_cell());
        assert_eq!((m.hover, f.hover), (vec![DrawdownLine::Pending], vec![]));
    }

    #[test]
    fn without_a_drawdown_from_the_server_both_show_none() {
        // A server that predates the drawdowns.
        let v = DrawdownView::of_row(&row_at(&D6, Some("9.5"), true), million());
        assert_eq!(
            (v.status, texts(&v)),
            (DrawdownStatus::Unknown, ("—".into(), "—".into()))
        );
        assert!(v.mdd_cell().hover.is_empty() && v.recovery_cell().hover.is_empty());
        // A row without a position.
        let target_only = PositionRow {
            position: None,
            ..row(&D6, None, track(Some(window(D1, "0", "1", "0")), None))
        };
        assert_eq!(
            DrawdownView::of_row(&target_only, million()).status,
            DrawdownStatus::Unknown
        );
    }

    #[test]
    fn without_a_capital_the_recovery_factor_goes_by_the_amounts() {
        // R = -3.03 and M = 3.03 (the fill of D7).
        let again = track(Some(window(D7, "1429.1", "1429.1", "0")), None);
        let r = row(&D7_AGAIN, None, again);
        let cases = [
            (million(), "0.00%", "0.00"),
            (None, "—", "-1.00"),
            (Some(Amount::ZERO), "—", "-1.00"),
            (Some(amt("-5")), "—", "-1.00"),
        ];
        for (deposits, pct, rf) in cases {
            let v = DrawdownView::of_row(&r, deposits);
            assert_eq!(texts(&v), (pct.to_string(), rf.to_string()), "{deposits:?}");
        }
        // Without a percentage the hover has no capital and no note on it.
        let v = DrawdownView::of_row(&r, None);
        assert_eq!(
            v.mdd_cell().hover,
            [
                DrawdownLine::Fall {
                    high: Amount::ZERO,
                    now: amt("-3.03"),
                    mdd: amt("3.03"),
                    over: None
                },
                DrawdownLine::Since {
                    day: D7,
                    prior_mdd: Amount::ZERO
                },
            ]
        );
        assert_eq!(
            v.recovery_cell().hover,
            [DrawdownLine::Ratio {
                node: DrawdownNode::Position,
                pnl: amt("-3.03"),
                mdd: amt("3.03"),
                centi: -100
            }]
        );
        // A row in another currency: the CNY deposits are not its capital.
        let usd = PositionRow {
            ccy: Ccy::USD,
            ..r.clone()
        };
        let v = DrawdownView::of_row(&usd, million());
        assert_eq!((v.capital, texts(&v)), (None, ("—".into(), "-1.00".into())));
        // No drawdown without a capital: 0.00.
        let crossed = track(Some(window(D2, "-201.98", "-201.98", "0")), None);
        assert_eq!(
            texts(&DrawdownView::of_row(&row(&CROSSED, Some("9.6"), crossed), None)),
            ("—".into(), "0.00".into())
        );
        // R = 50,000 and M = 30: below 0.01% of 1,000,000.00, 0.03% of 100,000.00.
        let rich = Day {
            q_open: 1_000,
            prev: "10",
            open_cost: "10000",
            prior: "50000",
            ..BASE
        };
        let r = row(&rich, None, track(Some(window(D1, "0", "50030", "30")), None));
        assert_eq!(DayPnl::of(&r).unwrap().to_date, amt("50000"));
        assert_eq!(
            texts(&DrawdownView::of_row(&r, million())),
            ("0.00%".into(), "0.00".into())
        );
        assert_eq!(
            texts(&DrawdownView::of_row(&r, Some(amt("100000")))),
            ("0.03%".into(), "1666.67".into())
        );
    }

    /// The CNY row of a cash answer with deposits of 1,000,000.00.
    fn cash() -> CashSnapshot {
        CashSnapshot {
            ccy: Ccy::CNY,
            transfers: amt("1000000"),
            flows: Amount::ZERO,
            cash: amt("951459.1"),
            orders: Amount::ZERO,
            margin: Amount::ZERO,
            recallable: Amount::ZERO,
        }
    }

    /// `snap` as a position in `market` and `ccy`.
    fn moved(mut snap: PositionSnapshot, market: Market, symbol: &str, ccy: Ccy) -> PositionSnapshot {
        (snap.market, snap.symbol, snap.ccy) = (market, symbol.into(), ccy);
        snap
    }

    #[test]
    fn the_summary_reads_the_accounts_window_at_its_a_share_pnl_to_date() {
        // The account holds the worked example's position only and started at 0; after the close
        // of D5 its window is that of the position.
        let after_d5 = window(D0, "0", "5459.1", "6000");
        let held = row(&D6, Some("9.5"), track(Some(window(D1, "0", "5459.1", "6000")), None));
        let all = vec![held];
        assert_eq!(account_to_date(&all), amt("-1040.9"));
        let t = totals_with(Some(&cash()), AccountWindow::Known(Some(after_d5)), &all);
        let v = t.drawdown;
        assert_eq!(
            (v.node, v.capital, texts(&v)),
            (DrawdownNode::Account, million(), ("0.65%".into(), "-0.16".into()))
        );
        // The third line says the capital is the deposits, as the summary's `%` beside it.
        assert_eq!(
            v.mdd_cell().hover,
            [
                DrawdownLine::Fall {
                    high: amt("5459.1"),
                    now: amt("-1040.9"),
                    mdd: amt("6500"),
                    over: Some((amt("1000000"), 65))
                },
                DrawdownLine::Since {
                    day: D0,
                    prior_mdd: amt("6000")
                },
                DrawdownLine::CapitalNote,
            ]
        );
        let f = v.recovery_cell();
        assert_eq!(
            (f.tone, f.hover),
            (
                DrawdownTone::Loss,
                vec![
                    DrawdownLine::Ratio {
                        node: DrawdownNode::Account,
                        pnl: amt("-1040.9"),
                        mdd: amt("6500"),
                        centi: -16
                    },
                    DrawdownLine::WindowDef { day: D0 },
                ]
            )
        );
        // The position's row shows the same at D6 13:00.
        assert_eq!(
            texts(&DrawdownView::of_row(&all[0], t.deposits)),
            ("0.65%".into(), "-0.16".into())
        );

        // The close of D7: the position started its next round, the account goes on: 0.60% and
        // 1,126.07 ÷ 6,000.00 = 0.19 against the row's 0.03% and -1.00.
        let after_d6 = window(D0, "0", "5459.1", "6000");
        let again = row(
            &D7_AGAIN,
            Some("10"),
            track(Some(window(D7, "1429.1", "1429.1", "0")), ended("6000", "1429.1")),
        );
        let all = vec![again];
        let t = totals_with(Some(&cash()), AccountWindow::Known(Some(after_d6)), &all);
        assert_eq!(
            (running(&t.drawdown).s_now, texts(&t.drawdown)),
            (amt("1126.07"), ("0.60%".into(), "0.19".into()))
        );
        assert_eq!(
            texts(&DrawdownView::of_row(&all[0], t.deposits)),
            ("0.03%".into(), "-1.00".into())
        );
        assert_eq!(t.drawdown.recovery_cell().tone, DrawdownTone::Gain);
    }

    #[test]
    fn the_accounts_pnl_to_date_takes_its_a_share_cny_rows_only() {
        let a = row_at(&D6, Some("9.5"), true);
        let fx_cny = moved(
            Day {
                symbol: "USDCNH",
                prior: "500",
                ..BASE
            }
            .snapshot(),
            Market::Fx,
            "USDCNH",
            Ccy::CNY,
        );
        let usd = moved(
            Day {
                symbol: "EURUSD",
                prior: "70",
                ..BASE
            }
            .snapshot(),
            Market::Fx,
            "EURUSD",
            Ccy::USD,
        );
        let mut all = rows_with(&[fx_cny, usd], &[], &[], &LivePrices::default(), 0, 0);
        all.push(a);
        // The summary's P&L to date has every CNY row; the drawdown's the A-share ones.
        let t = totals_with(
            Some(&cash()),
            AccountWindow::Known(Some(window(D0, "0", "5459.1", "6000"))),
            &all,
        );
        assert_eq!(
            (t.day.to_date, running(&t.drawdown).s_now),
            (amt("-540.9"), amt("-1040.9"))
        );
        assert_eq!(account_to_date(&all), amt("-1040.9"));
    }

    #[test]
    fn the_summary_before_the_first_close_without_drawdowns_and_without_cash() {
        let all = vec![row_at(&D6, Some("9.5"), true)];
        // Before the account's first close: — and —, starting at the next close.
        let v = totals_with(Some(&cash()), AccountWindow::Known(None), &all).drawdown;
        assert_eq!(
            (v.status, texts(&v)),
            (DrawdownStatus::Pending, ("—".into(), "—".into()))
        );
        assert_eq!(
            (v.mdd_cell().hover, v.recovery_cell().hover),
            (vec![DrawdownLine::Pending], vec![])
        );
        // No answer with drawdowns: — and —, no hover; so are the totals without the account's window.
        for t in [
            totals_with(Some(&cash()), AccountWindow::Unknown, &all),
            totals(Some(&cash()), &all),
        ] {
            assert_eq!(
                (t.drawdown.status, texts(&t.drawdown)),
                (DrawdownStatus::Unknown, ("—".into(), "—".into()))
            );
            assert!(t.drawdown.mdd_cell().hover.is_empty());
        }
        // Without a cash answer: no percentage, the factor by the amounts.
        let v = totals_with(
            None,
            AccountWindow::Known(Some(window(D0, "0", "5459.1", "6000"))),
            &all,
        )
        .drawdown;
        assert_eq!((v.capital, texts(&v)), (None, ("—".into(), "-0.16".into())));
        // Deposits of zero, an account funded with shares only: the same.
        let shares_only = CashSnapshot {
            transfers: Amount::ZERO,
            ..cash()
        };
        let v = totals_with(
            Some(&shares_only),
            AccountWindow::Known(Some(window(D0, "0", "5459.1", "6000"))),
            &all,
        )
        .drawdown;
        assert_eq!(texts(&v), ("—".into(), "-0.16".into()));
        // Below 0.01%: the summary says so as the rows do.
        let tiny = totals_with(
            Some(&cash()),
            AccountWindow::Known(Some(window(D0, "-1040", "-1040", "0"))),
            &all,
        )
        .drawdown;
        assert_eq!(
            (texts(&tiny), tiny.recovery_cell().hover),
            (
                ("0.00%".into(), "0.00".into()),
                vec![DrawdownLine::BelowOneBp { mdd: amt("0.9") }]
            )
        );
    }

    #[test]
    fn tones_follow_the_sign_of_the_factor_shown() {
        assert_eq!(
            [DrawdownTone::of(16), DrawdownTone::of(-1), DrawdownTone::of(0)],
            [DrawdownTone::Gain, DrawdownTone::Loss, DrawdownTone::Default]
        );
        assert_eq!(
            DrawdownView::default().recovery_cell(),
            DrawdownCell {
                text: None,
                tone: DrawdownTone::Default,
                hover: vec![]
            }
        );
    }
}
