//! The account's risk control as the plan and funds tabs show it ([`crate::ui::plan`],
//! [`crate::ui::funds`]): the risk plan the
//! account service answers to query kind 10 ([`RiskState`]), which markets it tracks
//! ([`market_risk`]), what the risk columns of a row show ([`risk_cells`]), and what an order window
//! checks an order against, warning only ([`ticket_risk`]).
//!
//! Every figure is the server's: the baseline, the levels, the quantity now and the working orders,
//! what may still be bought or sold ([`RiskPlanSymbol::buyable`], [`RiskPlanSymbol::can_sell`]) and
//! what is left of a pool. The window works out no level of its own.
//!
//! # Answers
//!
//! | Answer | State |
//! |---|---|
//! | a plan | it replaces the last one; no failure |
//! | `4004` | the server serves no risk control: no plan, and the tab says so |
//! | another status, none within 15 s, or a status 0 without a plan the SDK could read | the last plan stays; the failure is named |
//!
//! A plan is current when its risk day is today (Shanghai) and its baseline is in place
//! ([`is_current`]). Until then the tab shows the figures it has greyed out with `待换日同步`, and the
//! order windows check nothing against them.
//!
//! # Markets
//!
//! The answer names every market the server's configuration lists with its mode
//! ([`RiskPlan::markets`]); a market it does not list is off ([`MarketRisk`]). Symbol rows are of
//! tracked markets only, and every pool names the tracked markets whose orders use it.
//!
//! An answer without market items (a server that does not send them) is read from its rows and
//! pools: a market is tracked when a symbol row or a pool names it, in the mode its symbol rows
//! carry; a market neither names is off. Such an answer cannot say that a market without rows runs
//! in shadow mode.
//!
//! # Units
//!
//! Quantities are signed, in the unit the symbol row names ([`QtyUnit`]): shares, shown as lots with
//! up to two decimals (`23`, `0.5`), or units of the base currency of an FX pair, shown with
//! thousands separators (`300,000`) ([`qty_text`]).

use kunlun_client::common::market::SymbolShape;
use kunlun_client::{
    classify_symbol, Amount, Ccy, Market, QtyUnit, QueryResult, RejectCode, RiskMode, RiskPlan, RiskPlanSymbol,
};

use super::money::grouped_int;
use super::targets::signed_lots;

/// Why the last risk plan query brought no plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiskFailure {
    /// Answered with this status (not `4004`)
    Status(u16),
    /// Not answered within [`super::positions::QUERY_TIMEOUT_US`]
    TimedOut,
    /// Answered with status 0 but without a plan the SDK could read
    Unreadable,
}

/// What the window knows of the account's risk control (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RiskState {
    /// The last plan answered
    plan: Option<RiskPlan>,
    /// The plan query was answered `4004`
    not_served: bool,
    /// Why the last query brought no plan
    failure: Option<RiskFailure>,
}

impl RiskState {
    /// Takes the answer to a plan query; `true` when the plan changed.
    pub fn on_answer(&mut self, r: QueryResult) -> bool {
        if r.status == RejectCode::UnsupportedMessage.as_u16() {
            self.not_served = true;
            self.failure = None;
            return self.plan.take().is_some();
        }
        if !r.is_ok() {
            self.failure = Some(RiskFailure::Status(r.status));
            return false;
        }
        let Some(plan) = r.risk_plan else {
            self.failure = Some(RiskFailure::Unreadable);
            return false;
        };
        self.not_served = false;
        self.failure = None;
        let changed = self.plan.as_ref() != Some(&plan);
        self.plan = Some(plan);
        changed
    }

    /// The plan query was not answered in time.
    pub fn on_timeout(&mut self) {
        self.failure = Some(RiskFailure::TimedOut);
    }

    /// The last plan answered, whatever its day.
    pub fn plan(&self) -> Option<&RiskPlan> {
        self.plan.as_ref()
    }

    /// The last plan when it is current on `today` (`YYYYMMDD`, Shanghai).
    pub fn current(&self, today: u32) -> Option<&RiskPlan> {
        self.plan.as_ref().filter(|p| is_current(p, today))
    }

    /// Whether the server serves risk control: the plan query was not answered `4004`.
    pub fn served(&self) -> bool {
        !self.not_served
    }

    /// Why the last query brought no plan.
    pub fn failure(&self) -> Option<RiskFailure> {
        self.failure
    }

    /// Whether the last plan waits for the risk day of `today`: there is one, and it is not current.
    pub fn waits_for_day(&self, today: u32) -> bool {
        self.plan.as_ref().is_some_and(|p| !is_current(p, today))
    }
}

/// Whether `plan` is of `today` (`YYYYMMDD`) with its baseline in place.
pub fn is_current(plan: &RiskPlan, today: u32) -> bool {
    plan.header.ready && plan.header.day.map(|d| d.yyyymmdd()) == Some(today)
}

/// Whether the account service tracks the orders of a market.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarketRisk {
    /// Off: orders pass unchecked and untracked
    Off,
    /// Tracked, in this mode; without market items in the answer, only when a symbol row of the
    /// market says so
    Tracked(Option<RiskMode>),
}

/// How the account service treats the orders of `market` by `plan`: by the market's item, or, in an
/// answer without market items, by its symbol rows and pools (see the module documentation).
pub fn market_risk(plan: &RiskPlan, market: Market) -> MarketRisk {
    if !plan.markets.is_empty() {
        return match plan.market(market) {
            Some(m) if m.mode.is_tracked() => MarketRisk::Tracked(Some(m.mode)),
            _ => MarketRisk::Off,
        };
    }
    if let Some(s) = plan.symbols.iter().find(|s| s.market == market) {
        return if s.mode.is_tracked() {
            MarketRisk::Tracked(Some(s.mode))
        } else {
            MarketRisk::Off
        };
    }
    if plan.pools.iter().any(|p| p.markets.contains(&market)) {
        MarketRisk::Tracked(None)
    } else {
        MarketRisk::Off
    }
}

/// The markets of `markets` that run in shadow mode by `plan` ([`market_risk`]), in the order given.
pub fn shadow_markets(plan: &RiskPlan, markets: &[Market]) -> Vec<Market> {
    markets
        .iter()
        .copied()
        .filter(|m| market_risk(plan, *m) == MarketRisk::Tracked(Some(RiskMode::Shadow)))
        .collect()
}

/// What the risk columns of a row show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiskCells<'a> {
    /// Nothing: a row of a margin class, which the risk plan does not speak of
    Blank,
    /// `—`: the market's risk control is off
    MarketOff,
    /// `—`: the market is tracked but the answer has no row of the symbol
    NoData,
    /// The symbol's row
    Symbol(&'a RiskPlanSymbol),
}

/// The risk columns of the row of `market`, `symbol` and `cash` (whether it is a cash row) by
/// `plan`.
pub fn risk_cells<'a>(plan: &'a RiskPlan, market: Market, symbol: &str, cash: bool) -> RiskCells<'a> {
    if !cash {
        return RiskCells::Blank;
    }
    match (market_risk(plan, market), plan.symbol(market, symbol)) {
        (MarketRisk::Off, _) => RiskCells::MarketOff,
        (MarketRisk::Tracked(_), Some(s)) => RiskCells::Symbol(s),
        (MarketRisk::Tracked(_), None) => RiskCells::NoData,
    }
}

/// What may still be sold by the lower level alone: `max(0, qty_now − lower − working_sell)`.
pub fn sellable_by_level(s: &RiskPlanSymbol) -> i64 {
    s.qty_now.saturating_sub(s.lower).saturating_sub(s.working_sell).max(0)
}

/// Whether the risk plan names a setting of the manager for `market` and `symbol`.
pub fn has_setting(plan: &RiskPlan, market: Market, symbol: &str) -> bool {
    plan.symbol(market, symbol)
        .is_some_and(|s| s.source == kunlun_client::SettingSource::Manager)
}

/// A quantity in `unit` as the tab shows it: signed lots for shares (`23`, `-0.5`), units with
/// thousands separators otherwise (`300,000`).
pub fn qty_text(unit: QtyUnit, q: i64) -> String {
    match unit {
        QtyUnit::Shares => signed_lots(q),
        QtyUnit::BaseUnits => grouped_int(q),
    }
}

/// The base currency of an FX pair, the unit of its quantities (`EUR` of `EURUSD`); `None` for any
/// other symbol.
pub fn base_unit(market: Market, symbol: &str) -> Option<Ccy> {
    if market != Market::Fx {
        return None;
    }
    match classify_symbol(symbol) {
        SymbolShape::Fx { base, .. } => Some(Ccy(base)),
        _ => None,
    }
}

/// The latest risk plan's figures an order of an order window is checked against, warning only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketRisk {
    /// The symbol's row, when the plan names it
    pub symbol: Option<RiskPlanSymbol>,
    /// What is left of the day's limit of the pool the market's orders use
    pub remaining: Option<Amount>,
    /// The market runs in shadow mode: the server refuses nothing
    pub shadow: bool,
}

/// What an order of `market` and `symbol` is checked against by `plan`; `None` while the market's
/// risk control is off. The pool is that of the symbol's currency (an FX pair's quote currency), as
/// the server measures the order; for a symbol without one, the first pool the market uses.
pub fn ticket_risk(plan: &RiskPlan, market: Market, symbol: &str) -> Option<TicketRisk> {
    let MarketRisk::Tracked(mode) = market_risk(plan, market) else {
        return None;
    };
    let row = plan.symbol(market, symbol).filter(|s| s.mode.is_tracked());
    let pool = match Ccy::for_symbol(market, symbol) {
        Some(c) => plan.pool(c),
        None => plan.pools.iter().find(|p| p.markets.contains(&market)),
    };
    Some(TicketRisk {
        symbol: row.cloned(),
        remaining: pool.map(|p| p.remaining),
        shadow: mode == Some(RiskMode::Shadow),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use kunlun_client::{
        LevelBound, LimitInput, QueryKind, RiskDay, RiskPlanHeader, RiskPlanMarket, RiskPlanPool, SettingSource,
    };

    use super::*;

    pub(crate) const DAY: u32 = 20_261_110;

    pub(crate) fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    /// The pool of `ccy` used by `markets`: a baseline of `base`, the limit as given, `limit` and
    /// `used` of it.
    pub(crate) fn pool(
        ccy: Ccy,
        markets: &[Market],
        base: &str,
        input: LimitInput,
        limit: &str,
        used: &str,
    ) -> RiskPlanPool {
        RiskPlanPool {
            ccy,
            base_cash: amt(base),
            adj_margin: Amount::ZERO,
            adj_funding: Amount::ZERO,
            limit_input: input,
            limit: amt(limit),
            used: amt(used),
            remaining: amt(limit) - amt(used),
            source: if input == LimitInput::DEFAULT {
                SettingSource::Default
            } else {
                SettingSource::Manager
            },
            set_us: 0,
            clamped: false,
            markets: markets.to_vec(),
        }
    }

    /// The row of `symbol` with the default levels of a baseline of `base`: `[lower, upper]`, the
    /// quantity now and nothing working.
    pub(crate) fn symbol(
        market: Market,
        mode: RiskMode,
        symbol: &str,
        base: i64,
        (lower, upper): (i64, i64),
        qty_now: i64,
    ) -> RiskPlanSymbol {
        RiskPlanSymbol {
            market,
            mode,
            symbol: symbol.into(),
            qty_unit: QtyUnit::for_market(market),
            base_qty: base,
            lower,
            upper,
            lower_input: LevelBound::DEFAULT_LOWER,
            upper_input: LevelBound::DEFAULT_UPPER,
            qty_now,
            working_buy: 0,
            working_sell: 0,
            sellable: (market == Market::CnA).then_some(base.max(0)),
            source: SettingSource::Default,
            set_us: 0,
        }
    }

    /// The item of `market` in `mode`, its orders accepted.
    pub(crate) fn market_item(market: Market, mode: RiskMode) -> RiskPlanMarket {
        RiskPlanMarket {
            market,
            mode,
            ready: true,
        }
    }

    /// The plan of the account of the worked example on `day`: CNY 1,200,000.00 at 50% (600,000.00,
    /// 510,000.00 used); 600519 2,000 at the baseline, 2,300 now, 300 buying; 000002 never held,
    /// upper level 5,000 set by the manager; A-shares enforced. USD 95,000.00, FX in shadow:
    /// EURUSD 200,000 at the baseline, 300,000 now.
    pub(crate) fn plan(day: u32, ready: bool) -> RiskPlan {
        let mut buying = symbol(Market::CnA, RiskMode::Enforce, "600519", 2_000, (1_000, 3_000), 2_300);
        buying.working_buy = 300;
        let set = RiskPlanSymbol {
            upper_input: LevelBound::Qty { qty: 5_000 },
            source: SettingSource::Manager,
            set_us: 1_794_281_520_000_000,
            ..symbol(Market::CnA, RiskMode::Enforce, "000002", 0, (0, 5_000), 0)
        };
        RiskPlan {
            header: RiskPlanHeader {
                day: RiskDay::from_yyyymmdd(day),
                ready,
                synced_us: 1_794_268_803_000_000,
                version: 8,
            },
            markets: vec![
                market_item(Market::Fx, RiskMode::Shadow),
                market_item(Market::CnA, RiskMode::Enforce),
            ],
            pools: vec![
                pool(
                    Ccy::CNY,
                    &[Market::CnA],
                    "1200000",
                    LimitInput::Pct { bp: 5_000 },
                    "600000",
                    "510000",
                ),
                pool(Ccy::USD, &[Market::Fx], "95000", LimitInput::DEFAULT, "95000", "5424"),
            ],
            symbols: vec![
                set,
                buying,
                symbol(
                    Market::Fx,
                    RiskMode::Shadow,
                    "EURUSD",
                    200_000,
                    (100_000, 300_000),
                    300_000,
                ),
            ],
        }
    }

    fn answer(status: u16, plan: Option<RiskPlan>) -> QueryResult {
        QueryResult {
            request_id: 1,
            kind: QueryKind::RiskPlan,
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
        }
    }

    #[test]
    fn answers_replace_the_plan_and_failures_keep_it() {
        let mut s = RiskState::default();
        assert_eq!(
            (s.plan(), s.served(), s.failure(), s.waits_for_day(DAY)),
            (None, true, None, false)
        );
        assert!(s.on_answer(answer(0, Some(plan(DAY, true)))));
        assert!(
            !s.on_answer(answer(0, Some(plan(DAY, true)))),
            "the same plan changes nothing"
        );
        assert_eq!((s.current(DAY), s.waits_for_day(DAY)), (Some(&plan(DAY, true)), false));
        // A failure keeps the plan and is named until the next plan.
        assert!(!s.on_answer(answer(6000, None)));
        assert_eq!(
            (s.plan().is_some(), s.failure()),
            (true, Some(RiskFailure::Status(6000)))
        );
        s.on_timeout();
        assert_eq!(s.failure(), Some(RiskFailure::TimedOut));
        assert!(!s.on_answer(answer(0, None)));
        assert_eq!(s.failure(), Some(RiskFailure::Unreadable));
        assert!(!s.on_answer(answer(0, Some(plan(DAY, true)))));
        assert_eq!(s.failure(), None);
        // 4004: no risk control; the plan goes, which is no failure.
        assert!(s.on_answer(answer(4004, None)));
        assert_eq!((s.plan(), s.served(), s.failure()), (None, false, None));
        assert!(!s.on_answer(answer(4004, None)), "nothing left to drop");
        assert!(s.on_answer(answer(0, Some(plan(DAY, true)))));
        assert!(s.served(), "served again");
    }

    #[test]
    fn a_plan_is_current_on_its_day_with_its_baseline() {
        let mut s = RiskState::default();
        s.on_answer(answer(0, Some(plan(DAY - 1, true))));
        assert_eq!((s.current(DAY), s.waits_for_day(DAY)), (None, true), "yesterday's");
        assert!(s.current(DAY - 1).is_some());
        s.on_answer(answer(0, Some(plan(DAY, false))));
        assert_eq!(
            (s.current(DAY), s.waits_for_day(DAY)),
            (None, true),
            "today's, its baseline pending"
        );
        let mut none = plan(DAY, true);
        none.header.day = None;
        assert!(!is_current(&none, DAY), "before the first risk day");
        assert!(is_current(&plan(DAY, true), DAY));
    }

    #[test]
    fn markets_take_their_mode_from_their_items() {
        let p = plan(DAY, true);
        assert_eq!(
            market_risk(&p, Market::CnA),
            MarketRisk::Tracked(Some(RiskMode::Enforce))
        );
        assert_eq!(market_risk(&p, Market::Fx), MarketRisk::Tracked(Some(RiskMode::Shadow)));
        assert_eq!(shadow_markets(&p, &[Market::CnA, Market::Fx]), [Market::Fx]);
        // FX in shadow without a symbol row or a pool: still tracked, still a trial run.
        let mut bare = p.clone();
        bare.symbols.retain(|s| s.market == Market::CnA);
        bare.pools.retain(|p| p.ccy == Ccy::CNY);
        assert_eq!(
            market_risk(&bare, Market::Fx),
            MarketRisk::Tracked(Some(RiskMode::Shadow))
        );
        assert_eq!(shadow_markets(&bare, &[Market::CnA, Market::Fx]), [Market::Fx]);
        assert_eq!(risk_cells(&bare, Market::Fx, "EURUSD", true), RiskCells::NoData);
        assert!(ticket_risk(&bare, Market::Fx, "EURUSD").unwrap().shadow);
        // An item that says off, and a market without an item, are off whatever the rows say.
        let mut off = p.clone();
        off.markets[0].mode = RiskMode::Off;
        assert_eq!(
            (market_risk(&off, Market::Fx), shadow_markets(&off, &[Market::Fx])),
            (MarketRisk::Off, vec![])
        );
        assert_eq!(
            (
                risk_cells(&off, Market::Fx, "EURUSD", true),
                ticket_risk(&off, Market::Fx, "EURUSD")
            ),
            (RiskCells::MarketOff, None)
        );
        let mut unlisted = p.clone();
        unlisted.markets.retain(|m| m.market == Market::CnA);
        assert_eq!(market_risk(&unlisted, Market::Fx), MarketRisk::Off);
        assert_eq!(
            market_risk(&unlisted, Market::CnA),
            MarketRisk::Tracked(Some(RiskMode::Enforce))
        );
    }

    #[test]
    fn without_market_items_markets_are_tracked_when_a_row_or_a_pool_names_them() {
        let mut p = plan(DAY, true);
        p.markets.clear();
        assert_eq!(
            market_risk(&p, Market::CnA),
            MarketRisk::Tracked(Some(RiskMode::Enforce))
        );
        assert_eq!(market_risk(&p, Market::Fx), MarketRisk::Tracked(Some(RiskMode::Shadow)));
        assert_eq!(shadow_markets(&p, &[Market::CnA, Market::Fx]), [Market::Fx]);
        // FX without rows: tracked by its pool, its mode not known; without the pool, off.
        let mut q = p.clone();
        q.symbols.retain(|s| s.market == Market::CnA);
        assert_eq!(market_risk(&q, Market::Fx), MarketRisk::Tracked(None));
        assert!(shadow_markets(&q, &[Market::Fx]).is_empty());
        q.pools.retain(|p| p.ccy == Ccy::CNY);
        assert_eq!(market_risk(&q, Market::Fx), MarketRisk::Off);
        // A row that says off.
        let mut off = p.clone();
        off.symbols
            .iter_mut()
            .filter(|s| s.market == Market::Fx)
            .for_each(|s| s.mode = RiskMode::Off);
        assert_eq!(market_risk(&off, Market::Fx), MarketRisk::Off);
        assert_eq!(risk_cells(&off, Market::Fx, "EURUSD", true), RiskCells::MarketOff);
    }

    #[test]
    fn a_rows_risk_columns_follow_its_symbol_and_market() {
        let p = plan(DAY, true);
        let RiskCells::Symbol(s) = risk_cells(&p, Market::CnA, "600519", true) else {
            panic!()
        };
        // Upper 3,000 − 2,300 now − 300 buying; 2,300 − 1,000, capped by the T+1 2,000.
        assert_eq!((s.buyable(), s.can_sell(), sellable_by_level(s)), (400, 1_300, 1_300));
        assert_eq!(
            risk_cells(&p, Market::CnA, "600519", false),
            RiskCells::Blank,
            "a margin row"
        );
        assert_eq!(risk_cells(&p, Market::CnA, "300750", true), RiskCells::NoData);
        let mut cna_off = p.clone();
        cna_off.markets[1].mode = RiskMode::Off;
        cna_off.symbols.retain(|s| s.market == Market::Fx);
        cna_off.pools.retain(|p| p.ccy == Ccy::USD);
        assert_eq!(risk_cells(&cna_off, Market::CnA, "600519", true), RiskCells::MarketOff);
        cna_off.markets.clear();
        assert_eq!(
            risk_cells(&cna_off, Market::CnA, "600519", true),
            RiskCells::MarketOff,
            "without market items, by the rows and pools"
        );
        // Settings of the manager.
        assert!(
            has_setting(&p, Market::CnA, "000002")
                && !has_setting(&p, Market::CnA, "600519")
                && !has_setting(&p, Market::Fx, "000002")
        );
    }

    #[test]
    fn quantities_show_in_lots_or_base_units() {
        assert_eq!(
            [
                qty_text(QtyUnit::Shares, 2_300),
                qty_text(QtyUnit::Shares, 50),
                qty_text(QtyUnit::Shares, -150)
            ],
            ["23", "0.5", "-1.5"]
        );
        assert_eq!(
            [
                qty_text(QtyUnit::BaseUnits, 300_000),
                qty_text(QtyUnit::BaseUnits, -1_234_567),
                qty_text(QtyUnit::BaseUnits, 0)
            ],
            ["300,000", "-1,234,567", "0"]
        );
        assert_eq!(
            (
                base_unit(Market::Fx, "EURUSD"),
                base_unit(Market::Fx, "GOLD"),
                base_unit(Market::CnA, "600519")
            ),
            (Ccy::new("EUR").ok(), None, None)
        );
    }

    #[test]
    fn an_order_is_checked_against_its_symbol_and_its_pool() {
        let p = plan(DAY, true);
        let r = ticket_risk(&p, Market::CnA, "600519").unwrap();
        assert_eq!(
            (r.symbol.as_ref().map(|s| s.symbol.as_str()), r.remaining, r.shadow),
            (Some("600519"), Some(amt("90000")), false)
        );
        // A symbol the plan does not name: the pool alone.
        let r = ticket_risk(&p, Market::CnA, "300750").unwrap();
        assert_eq!((r.symbol, r.remaining), (None, Some(amt("90000"))));
        assert!(ticket_risk(&p, Market::Fx, "EURUSD").unwrap().shadow);
        // FX uses the pool of the pair's quote currency, whichever pool comes first.
        let mut two = p.clone();
        two.pools.insert(
            0,
            pool(Ccy::JPY, &[Market::Fx], "1000000", LimitInput::DEFAULT, "1000000", "0"),
        );
        assert_eq!(
            ticket_risk(&two, Market::Fx, "EURUSD").unwrap().remaining,
            Some(amt("89576"))
        );
        assert_eq!(
            ticket_risk(&two, Market::Fx, "USDJPY").unwrap().remaining,
            Some(amt("1000000"))
        );
        // Off: nothing is checked.
        let mut off = p.clone();
        off.markets[1].mode = RiskMode::Off;
        off.symbols.retain(|s| s.market == Market::Fx);
        off.pools.retain(|p| p.ccy == Ccy::USD);
        assert_eq!(ticket_risk(&off, Market::CnA, "600519"), None);
    }
}
