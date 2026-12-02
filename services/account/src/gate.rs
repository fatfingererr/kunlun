//! Order admission gate: synchronous checks before requests enter a shard.
//!
//! New orders pass two groups of checks. The static checks
//! ([`IntakeGate::check_static`]) depend only on the order, the client data, and the
//! instrument file:
//!
//! 1. Signature ([`OrderSignatureVerifier`]; disabled by default).
//! 2. Basic validity: positive quantity and limit price, no price on a market order, a non-zero
//!    `client_ref`, and a valid symbol format. The ClOrdID is assigned after the gate.
//! 3. Account exists in client data and is active.
//! 4. Market from the order, instrument file, or symbol shape; defer to order if unresolved.
//! 5. Market permission.
//! 6. Instrument file readiness (`SymbolRepository::is_ready()`). Unknown instruments pass to
//!    order for evaluation; listed but disabled instruments are rejected.
//! 7. Per-order limits: global quantity, market parameters, instrument bounds, and notional value.
//!
//! The dispatch checks ([`IntakeGate::check_dispatchable`]) depend on the state of the path to
//! order:
//!
//! 8. Per-market trading halt ([`HaltFlags`]; a market whose schedule the off-hours queue owns
//!    halts only for an operational cause).
//! 9. At least one downstream order endpoint is connected.
//! 10. Risk engine is ready: every shard's engine runs and, for an order of a known market, can
//!     check that market's orders now (a market whose risk mode is `off` always can; a tracked
//!     one once the risk day's baseline is in place).
//!
//! An order on the direct path passes both groups ([`IntakeGate::check_new_order`]). An order
//! the off-hours queue takes passes the static checks, the market's operational halt, and the
//! trading units of its market ([`IntakeGate::check_units`]: lot size and price tick, as order checks them); at
//! its release it passes the static checks again ([`IntakeGate::recheck_queued`]) while the
//! dispatch checks decide whether the release proceeds or waits.
//!
//! Cancel and replace requests also check the original order's market halt and downstream connectivity.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

use kunlun_common::account_id::FullAccount;
use kunlun_common::customer::{AccountStatus, ClientRepository};
use kunlun_common::error::RejectCode;
use kunlun_common::market::{classify_symbol, Market, MarketParams, Price};
use kunlun_common::order_types::{OrdType, Side};
use kunlun_common::product::SymbolRepository;
use kunlun_common::wire::client::NewOrder;
use kunlun_common::wire::codec::ReplaceChange;

use crate::config::LimitsSection;
use crate::forward::LinkFlags;
use crate::order_cache::OrderRecord;
use crate::risk::EngineReadiness;

/// Order-gate rejection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateReject {
    /// Rejection code.
    pub code: RejectCode,
    /// Description.
    pub text: String,
}

impl GateReject {
    fn new(code: RejectCode, text: impl Into<String>) -> Self {
        Self {
            code,
            text: text.into(),
        }
    }
}

/// Trading-halt scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarketScope {
    /// One market.
    One(Market),
    /// All markets.
    All,
}

impl MarketScope {
    /// Parse `fx`, `cna`, or `all`.
    pub fn parse(s: &str) -> Option<Self> {
        if s.eq_ignore_ascii_case("all") {
            return Some(MarketScope::All);
        }
        Market::parse(s).map(MarketScope::One)
    }

    /// String value.
    pub fn as_str(self) -> &'static str {
        match self {
            MarketScope::One(m) => m.as_str(),
            MarketScope::All => "all",
        }
    }

    /// Markets covered.
    pub fn markets(self) -> Vec<Market> {
        match self {
            MarketScope::One(m) => vec![m],
            MarketScope::All => Market::ALL.to_vec(),
        }
    }
}

/// Causes holding a market's trading halt, as system names them in `stop_sending`.
///
/// | Cause | Name | Kind |
/// |---|---|---|
/// | [`HaltCauses::SCHEDULE`] | `schedule` | Scheduled: the market is outside system's sessions |
/// | [`HaltCauses::ORDER_STOP`] | `order_stop` | Operational: order asked to stop |
/// | [`HaltCauses::OTHER`] | `other` | Operational: any other name, and a halt pushed without causes |
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HaltCauses(u8);

impl HaltCauses {
    /// No cause: the market is not halted.
    pub const NONE: HaltCauses = HaltCauses(0);
    /// `schedule`.
    pub const SCHEDULE: HaltCauses = HaltCauses(1);
    /// `order_stop`.
    pub const ORDER_STOP: HaltCauses = HaltCauses(2);
    /// Any other cause.
    pub const OTHER: HaltCauses = HaltCauses(4);

    /// Causes of the given names; a name that is neither `schedule` nor `order_stop` counts as
    /// [`HaltCauses::OTHER`].
    pub fn from_names<S: AsRef<str>>(names: &[S]) -> Self {
        names.iter().fold(Self::NONE, |acc, n| {
            acc.with(match n.as_ref() {
                "schedule" => Self::SCHEDULE,
                "order_stop" => Self::ORDER_STOP,
                _ => Self::OTHER,
            })
        })
    }

    /// Causes of a `stop_sending` push: its `causes`, or, for a push that names none, the cause
    /// its `reason` names (`state_sync` and an absent reason count as [`HaltCauses::OTHER`]).
    pub fn from_push(reason: Option<&str>, causes: Option<&[String]>) -> Self {
        match causes {
            Some(c) if !c.is_empty() => Self::from_names(c),
            _ => match reason {
                Some(r @ ("schedule" | "order_stop")) => Self::from_names(&[r]),
                _ => Self::OTHER,
            },
        }
    }

    /// Both sets.
    pub fn with(self, other: HaltCauses) -> Self {
        Self(self.0 | other.0)
    }

    /// This set without `other`.
    pub fn without(self, other: HaltCauses) -> Self {
        Self(self.0 & !other.0)
    }

    /// Whether every cause of `other` is in the set.
    pub fn contains(self, other: HaltCauses) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether the set is empty.
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Names in a fixed order.
    pub fn names(self) -> Vec<&'static str> {
        [
            (Self::SCHEDULE, "schedule"),
            (Self::ORDER_STOP, "order_stop"),
            (Self::OTHER, "other"),
        ]
        .into_iter()
        .filter(|(c, _)| self.contains(*c))
        .map(|(_, n)| n)
        .collect()
    }
}

/// Per-market trading-halt causes.
///
/// A market is halted while any cause holds it, except that a market whose session schedule
/// the off-hours queue owns ([`HaltFlags::new`]) ignores [`HaltCauses::SCHEDULE`]: its own
/// direct windows and trading calendar decide when it queues and releases, and only an
/// operational halt stops it.
#[derive(Debug, Default)]
pub struct HaltFlags {
    fx: AtomicU8,
    cna: AtomicU8,
    own_schedule: Vec<Market>,
}

impl HaltFlags {
    /// Flags of markets none of which is halted; the off-hours queue owns the session schedule
    /// of `own_schedule`.
    pub fn new(own_schedule: impl IntoIterator<Item = Market>) -> Self {
        Self {
            own_schedule: own_schedule.into_iter().collect(),
            ..Self::default()
        }
    }

    fn cell(&self, m: Market) -> &AtomicU8 {
        match m {
            Market::Fx => &self.fx,
            Market::CnA => &self.cna,
        }
    }

    /// Whether the off-hours queue owns the session schedule of `m`.
    pub fn owns_schedule(&self, m: Market) -> bool {
        self.own_schedule.contains(&m)
    }

    /// Causes holding `m`.
    pub fn causes(&self, m: Market) -> HaltCauses {
        HaltCauses(self.cell(m).load(Ordering::SeqCst))
    }

    fn halts(&self, m: Market, causes: HaltCauses) -> bool {
        let effective = if self.owns_schedule(m) {
            causes.without(HaltCauses::SCHEDULE)
        } else {
            causes
        };
        !effective.is_empty()
    }

    /// Replace the causes of every market of `scope`; return the markets whose halt started or
    /// ended.
    pub fn set_causes(&self, scope: MarketScope, causes: HaltCauses) -> Vec<Market> {
        scope
            .markets()
            .into_iter()
            .filter(|m| {
                let before = HaltCauses(self.cell(*m).swap(causes.0, Ordering::SeqCst));
                self.halts(*m, before) != self.halts(*m, causes)
            })
            .collect()
    }

    /// Halt with an operational cause ([`HaltCauses::OTHER`]) or clear every cause; return
    /// whether any market's halt started or ended.
    pub fn set(&self, scope: MarketScope, halted: bool) -> bool {
        !self
            .set_causes(scope, if halted { HaltCauses::OTHER } else { HaltCauses::NONE })
            .is_empty()
    }

    /// Whether a market is halted.
    pub fn is_halted(&self, m: Market) -> bool {
        self.halts(m, self.causes(m))
    }

    /// Whether all markets are halted.
    pub fn all_halted(&self) -> bool {
        Market::ALL.iter().all(|m| self.is_halted(*m))
    }
}

/// Order-signature verification, disabled by default.
pub trait OrderSignatureVerifier: Send + Sync + 'static {
    /// Verify the raw K4 uplink `payload`.
    fn verify(&self, account: &FullAccount, session_id: u64, payload: &[u8]) -> Result<(), String>;
}

/// Signature verifier that accepts without checking.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopSignatureVerifier;

impl OrderSignatureVerifier for NoopSignatureVerifier {
    fn verify(&self, _account: &FullAccount, _session_id: u64, _payload: &[u8]) -> Result<(), String> {
        Ok(())
    }
}

/// Order admission gate.
pub struct IntakeGate {
    clients: Arc<dyn ClientRepository>,
    symbols: Arc<dyn SymbolRepository>,
    halts: Arc<HaltFlags>,
    links: Arc<LinkFlags>,
    readiness: Arc<EngineReadiness>,
    verifier: Arc<dyn OrderSignatureVerifier>,
    limits: LimitsSection,
    markets: HashMap<Market, MarketParams>,
}

impl IntakeGate {
    /// Create the gate.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        clients: Arc<dyn ClientRepository>,
        symbols: Arc<dyn SymbolRepository>,
        halts: Arc<HaltFlags>,
        links: Arc<LinkFlags>,
        readiness: Arc<EngineReadiness>,
        verifier: Arc<dyn OrderSignatureVerifier>,
        limits: LimitsSection,
        markets: HashMap<Market, MarketParams>,
    ) -> Self {
        Self {
            clients,
            symbols,
            halts,
            links,
            readiness,
            verifier,
            limits,
            markets,
        }
    }

    /// Trading-halt flags.
    pub fn halts(&self) -> &Arc<HaltFlags> {
        &self.halts
    }

    /// Infer an order's market from its explicit value, instrument file, or symbol shape.
    pub fn resolve_market(&self, explicit: Option<Market>, symbol: &str) -> Option<Market> {
        explicit
            .or_else(|| self.symbols.venue_of(symbol).map(|v| v.market))
            .or_else(|| classify_symbol(symbol).market())
    }

    /// Whether the account exists and may trade.
    pub fn check_account(&self, fa: &FullAccount) -> Result<(), GateReject> {
        match self.clients.status(fa) {
            None => Err(GateReject::new(
                RejectCode::InvalidAccount,
                format!("unknown account {fa}"),
            )),
            Some(AccountStatus::Active) => Ok(()),
            Some(s) => Err(GateReject::new(
                RejectCode::AccountDisabled,
                format!("account {fa} is {s:?}"),
            )),
        }
    }

    fn check_downstream(&self) -> Result<(), GateReject> {
        if !self.links.any_up() {
            return Err(GateReject::new(RejectCode::DownstreamUnavailable, "order link down"));
        }
        Ok(())
    }

    /// Reject when the market is halted; an unresolved market only when all markets are.
    pub fn check_market_open(&self, market: Option<Market>) -> Result<(), GateReject> {
        let halted = match market {
            Some(m) => self.halts.is_halted(m),
            None => self.halts.all_halted(),
        };
        if halted {
            let name = market.map_or("all", Market::as_str);
            return Err(GateReject::new(
                RejectCode::MarketHalted,
                format!("market {name} halted"),
            ));
        }
        Ok(())
    }

    /// Check a new order for the direct path ([`IntakeGate::check_static`], then
    /// [`IntakeGate::check_dispatchable`]); return its inferred market, or `None` to defer
    /// market selection to order.
    pub fn check_new_order(&self, session_id: u64, order: &NewOrder, raw: &[u8]) -> Result<Option<Market>, GateReject> {
        let market = self.check_static(session_id, order, raw)?;
        self.check_dispatchable(market)?;
        Ok(market)
    }

    /// Checks that depend only on the order, the client data, and the instrument file; return
    /// the inferred market, or `None` to defer market selection to order.
    pub fn check_static(&self, session_id: u64, order: &NewOrder, raw: &[u8]) -> Result<Option<Market>, GateReject> {
        self.verifier
            .verify(&order.full_account, session_id, raw)
            .map_err(|e| GateReject::new(RejectCode::InvalidField, format!("signature: {e}")))?;
        check_price_and_qty(order.ord_type, &order.price, order.qty)?;
        order
            .validate()
            .map_err(|e| GateReject::new(e.reject_code(), e.to_string()))?;
        self.check_terms(
            &order.full_account,
            order.market,
            &order.symbol,
            &order.price,
            order.qty,
        )
    }

    /// Account, market permission, instrument, and size checks of an order's terms.
    fn check_terms(
        &self,
        fa: &FullAccount,
        explicit: Option<Market>,
        symbol: &str,
        price: &Price,
        qty: u64,
    ) -> Result<Option<Market>, GateReject> {
        self.check_account(fa)?;
        let market = self.resolve_market(explicit, symbol);
        if let Some(m) = market {
            if !self.clients.can_trade(fa, m) {
                return Err(GateReject::new(
                    RejectCode::MarketNotPermitted,
                    format!("market {} not permitted", m.as_str()),
                ));
            }
        }
        if !self.symbols.is_ready() {
            return Err(GateReject::new(RejectCode::ServiceNotReady, "instruments not ready"));
        }
        if let Some(inst) = self.symbols.get(symbol) {
            if !inst.enabled {
                return Err(GateReject::new(
                    RejectCode::UnknownSymbol,
                    format!("{symbol} not tradable"),
                ));
            }
            if explicit.is_some_and(|m| m != inst.market) {
                return Err(GateReject::new(
                    RejectCode::UnknownMarket,
                    format!("{symbol} is not in market {}", explicit.map_or("", Market::as_str)),
                ));
            }
            if inst.min_qty.is_some_and(|min| qty < min) {
                return Err(GateReject::new(
                    RejectCode::InvalidQuantity,
                    "qty below instrument minimum",
                ));
            }
            if inst.max_qty.is_some_and(|max| qty > max) {
                return Err(GateReject::new(
                    RejectCode::InvalidQuantity,
                    "qty above instrument maximum",
                ));
            }
        }
        self.check_size_limits(market, price, qty)?;
        Ok(market)
    }

    /// Checks of the path to order: the market's halt flag, a connected downstream endpoint,
    /// and a risk engine ready for the market.
    pub fn check_dispatchable(&self, market: Option<Market>) -> Result<(), GateReject> {
        self.check_market_open(market)?;
        self.check_downstream()?;
        if !self.readiness.all_ready() {
            return Err(GateReject::new(RejectCode::ServiceNotReady, "risk engine not ready"));
        }
        if let Some(m) = market.filter(|m| !self.readiness.market_ready(*m)) {
            return Err(GateReject::new(
                RejectCode::ServiceNotReady,
                format!("risk engine not ready: market {m}"),
            ));
        }
        Ok(())
    }

    /// Trading units of `market`, as order checks them: the quantity is a multiple of the
    /// side's lot size and within the market's quantity cap, and a limit price is a multiple of
    /// the symbol's price tick.
    pub fn check_units(
        &self,
        market: Market,
        symbol: &str,
        side: Side,
        ord_type: OrdType,
        price: &Price,
        qty: u64,
    ) -> Result<(), GateReject> {
        let Some(params) = self.markets.get(&market) else {
            return Ok(());
        };
        if let Some(max) = params.max_order_qty.filter(|max| qty > *max) {
            return Err(GateReject::new(
                RejectCode::InvalidQuantity,
                format!("qty exceeds market limit {max}"),
            ));
        }
        if !params.qty_allowed(side, qty) {
            let lot = match side {
                Side::Buy => params.buy_lot_size,
                Side::Sell => params.sell_lot_size,
            };
            return Err(GateReject::new(
                RejectCode::InvalidQuantity,
                format!("qty {qty} is not a multiple of lot {lot}"),
            ));
        }
        if ord_type == OrdType::Limit {
            let tick = Price::new(1, params.price_scale_for(symbol)).unwrap_or(Price::ZERO);
            if !price.is_multiple_of_tick(tick) {
                return Err(GateReject::new(
                    RejectCode::InvalidPrice,
                    format!("price {price} is not a multiple of tick {tick}"),
                ));
            }
        }
        Ok(())
    }

    /// Static checks of a queued order at its release: its terms against the client data and the
    /// instrument file of that moment, and the trading units of its market. The signature was
    /// verified when the order arrived.
    pub fn recheck_queued(&self, order: &OrderRecord) -> Result<(), GateReject> {
        check_price_and_qty(order.ord_type, &order.price, order.qty)?;
        let market = self.check_terms(
            &order.full_account,
            order.market,
            &order.symbol,
            &order.price,
            order.qty,
        )?;
        match market {
            Some(m) => self.check_units(m, &order.symbol, order.side, order.ord_type, &order.price, order.qty),
            None => Ok(()),
        }
    }

    fn check_size_limits(&self, market: Option<Market>, price: &Price, qty: u64) -> Result<(), GateReject> {
        if self.limits.max_order_qty > 0 && qty > self.limits.max_order_qty {
            return Err(GateReject::new(
                RejectCode::InvalidQuantity,
                format!("qty exceeds limit {}", self.limits.max_order_qty),
            ));
        }
        if let Some(max) = market.and_then(|m| self.markets.get(&m)).and_then(|p| p.max_order_qty) {
            if qty > max {
                return Err(GateReject::new(
                    RejectCode::InvalidQuantity,
                    format!("qty exceeds market limit {max}"),
                ));
            }
        }
        if self.limits.max_order_notional > 0 && price.is_positive() {
            let scaled = price.notional(qty).unwrap_or(i128::MAX);
            let divisor = 10i128.checked_pow(u32::from(price.scale)).unwrap_or(i128::MAX);
            if scaled / divisor > i128::from(self.limits.max_order_notional) {
                return Err(GateReject::new(
                    RejectCode::InvalidQuantity,
                    format!("notional exceeds limit {}", self.limits.max_order_notional),
                ));
            }
        }
        Ok(())
    }

    /// Common cancel/replace checks: account, actionable original order, market not halted, and connected downstream.
    pub fn check_lifecycle(&self, fa: &FullAccount, orig: &OrderRecord) -> Result<(), GateReject> {
        self.check_account(fa)?;
        if orig.is_terminal() {
            return Err(GateReject::new(
                RejectCode::OrderAlreadyClosed,
                format!("order {} is {:?}", orig.order_id, orig.ord_status),
            ));
        }
        if orig.route_endpoint == 0 {
            return Err(GateReject::new(
                RejectCode::OrderNotFound,
                format!("order {} not yet forwarded", orig.order_id),
            ));
        }
        let market = self.resolve_market(orig.market, &orig.symbol);
        self.check_market_open(market)?;
        self.check_downstream()?;
        if !self.readiness.all_ready() {
            return Err(GateReject::new(RejectCode::ServiceNotReady, "risk engine not ready"));
        }
        Ok(())
    }

    /// Check replacement terms: positive new limit price and quantity above filled shares but within limits.
    pub fn check_replace_change(&self, orig: &OrderRecord, change: &ReplaceChange) -> Result<(), GateReject> {
        match change {
            ReplaceChange::Price(p) => {
                if orig.ord_type == OrdType::Market {
                    return Err(GateReject::new(RejectCode::InvalidPrice, "market order has no price"));
                }
                if !p.is_positive() {
                    return Err(GateReject::new(RejectCode::InvalidPrice, "price must be positive"));
                }
                self.check_size_limits(orig.market, p, orig.qty)
            }
            ReplaceChange::Qty(q) => {
                if *q == 0 || *q <= orig.cum_qty {
                    return Err(GateReject::new(
                        RejectCode::InvalidQuantity,
                        "new qty must exceed filled qty",
                    ));
                }
                self.check_size_limits(orig.market, &orig.price, *q)
            }
        }
    }
}

/// Basic validity: positive quantity and limit price, with no price on a market order.
pub fn check_price_and_qty(ord_type: OrdType, price: &Price, qty: u64) -> Result<(), GateReject> {
    if qty == 0 {
        return Err(GateReject::new(RejectCode::InvalidQuantity, "qty must be positive"));
    }
    match ord_type {
        OrdType::Limit if !price.is_positive() => Err(GateReject::new(
            RejectCode::InvalidPrice,
            "limit price must be positive",
        )),
        OrdType::Market if !price.is_zero() => Err(GateReject::new(
            RejectCode::InvalidPrice,
            "market order must not carry a price",
        )),
        _ => Ok(()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use kunlun_common::customer::FileClientRepository;
    use kunlun_common::order_types::TimeInForce;
    use kunlun_common::product::StaticSymbolRepository;

    pub(crate) const CLIENTS: &str = r#"
[[client]]
full_account = "A0010000001"
markets = ["fx", "cna"]
[[client]]
full_account = "A0010000003"
markets = ["fx"]
[[client]]
full_account = "A0010000005"
status = "suspended"
markets = ["fx"]
"#;

    pub(crate) const INSTRUMENTS: &str = r#"
[[instrument]]
symbol = "EURUSD"
market = "fx"
min_qty = 1000
[[instrument]]
symbol = "600519"
market = "cna"
[[instrument]]
symbol = "000001"
market = "cna"
enabled = false
"#;

    pub(crate) struct Fixture {
        pub gate: IntakeGate,
        pub halts: Arc<HaltFlags>,
        pub links: Arc<LinkFlags>,
        pub readiness: Arc<EngineReadiness>,
    }

    /// Gate of the test clients and instruments; the off-hours queue owns the A-share schedule.
    pub(crate) fn fixture(limits: LimitsSection) -> Fixture {
        let halts = Arc::new(HaltFlags::new([Market::CnA]));
        let links = LinkFlags::new(1);
        links.set(0, true);
        let readiness = EngineReadiness::new(1);
        readiness.mark(0, true);
        let mut markets = HashMap::new();
        markets.insert(Market::Fx, MarketParams::fx_default());
        let mut cna = MarketParams::cna_default();
        cna.max_order_qty = Some(1_000_000);
        markets.insert(Market::CnA, cna);
        let gate = IntakeGate::new(
            Arc::new(FileClientRepository::from_toml_str(CLIENTS).unwrap()),
            Arc::new(StaticSymbolRepository::from_toml_str(INSTRUMENTS).unwrap()),
            halts.clone(),
            links.clone(),
            readiness.clone(),
            Arc::new(NoopSignatureVerifier),
            limits,
            markets,
        );
        Fixture {
            gate,
            halts,
            links,
            readiness,
        }
    }

    pub(crate) fn order(acct: &str, symbol: &str, market: Option<Market>, qty: u64, price: Price) -> NewOrder {
        NewOrder {
            full_account: acct.parse().unwrap(),
            client_ref: 1,
            market,
            symbol: symbol.into(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            price,
            qty,
        }
    }

    fn px(m: i64, s: u8) -> Price {
        Price::new(m, s).unwrap()
    }

    fn code(r: Result<Option<Market>, GateReject>) -> RejectCode {
        r.unwrap_err().code
    }

    #[test]
    fn sanity_checks() {
        let f = fixture(LimitsSection::default());
        let g = &f.gate;
        assert_eq!(
            code(g.check_new_order(1, &order("A0010000001", "EURUSD", None, 0, px(1, 0)), b"")),
            RejectCode::InvalidQuantity
        );
        assert_eq!(
            code(g.check_new_order(1, &order("A0010000001", "EURUSD", None, 1_000, Price::ZERO), b"")),
            RejectCode::InvalidPrice
        );
        let mut mkt = order("A0010000001", "EURUSD", None, 1_000, px(1, 0));
        mkt.ord_type = OrdType::Market;
        assert_eq!(code(g.check_new_order(1, &mkt, b"")), RejectCode::InvalidPrice);
        mkt.price = Price::ZERO;
        assert_eq!(g.check_new_order(1, &mkt, b"").unwrap(), Some(Market::Fx));
        let mut no_ref = order("A0010000001", "EURUSD", None, 1_000, px(1, 0));
        no_ref.client_ref = 0;
        assert_eq!(code(g.check_new_order(1, &no_ref, b"")), RejectCode::InvalidField);
    }

    #[test]
    fn account_and_permission_checks() {
        let f = fixture(LimitsSection::default());
        let g = &f.gate;
        assert_eq!(
            code(g.check_new_order(1, &order("A0010000009", "EURUSD", None, 1_000, px(1, 0)), b"")),
            RejectCode::InvalidAccount
        );
        assert_eq!(
            code(g.check_new_order(1, &order("A0010000005", "EURUSD", None, 1_000, px(1, 0)), b"")),
            RejectCode::AccountDisabled
        );
        assert_eq!(
            code(g.check_new_order(1, &order("A0010000003", "600519", None, 100, px(1, 0)), b"")),
            RejectCode::MarketNotPermitted
        );
        assert_eq!(
            g.check_new_order(1, &order("A0010000003", "EURUSD", None, 1_000, px(1, 0)), b"")
                .unwrap(),
            Some(Market::Fx)
        );
    }

    #[test]
    fn stop_sending_is_per_market() {
        let f = fixture(LimitsSection::default());
        let g = &f.gate;
        f.halts.set(MarketScope::One(Market::Fx), true);
        assert_eq!(
            code(g.check_new_order(1, &order("A0010000001", "EURUSD", None, 1_000, px(1, 0)), b"")),
            RejectCode::MarketHalted
        );
        assert_eq!(
            g.check_new_order(1, &order("A0010000001", "600519", None, 100, px(1, 0)), b"")
                .unwrap(),
            Some(Market::CnA)
        );
        // Reject an instrument with an unknown market only when all markets are halted.
        assert_eq!(
            g.check_new_order(1, &order("A0010000001", "ZZZ123", None, 100, px(1, 0)), b"")
                .unwrap(),
            None
        );
        f.halts.set(MarketScope::All, true);
        assert_eq!(
            code(g.check_new_order(1, &order("A0010000001", "ZZZ123", None, 100, px(1, 0)), b"")),
            RejectCode::MarketHalted
        );
        f.halts.set(MarketScope::All, false);
        assert!(g
            .check_new_order(1, &order("A0010000001", "EURUSD", None, 1_000, px(1, 0)), b"")
            .is_ok());
    }

    #[test]
    fn instrument_and_size_limits() {
        let limits = LimitsSection {
            max_order_qty: 5_000_000,
            max_order_notional: 1_000_000,
            ..LimitsSection::default()
        };
        let f = fixture(limits);
        let g = &f.gate;
        // Defer instruments missing from the instrument file to order.
        assert_eq!(
            g.check_new_order(1, &order("A0010000001", "USDCHF", None, 1_000, px(1, 0)), b"")
                .unwrap(),
            Some(Market::Fx)
        );
        assert_eq!(
            code(g.check_new_order(1, &order("A0010000001", "000001", None, 100, px(1, 0)), b"")),
            RejectCode::UnknownSymbol
        );
        assert_eq!(
            code(g.check_new_order(1, &order("A0010000001", "EURUSD", None, 999, px(1, 0)), b"")),
            RejectCode::InvalidQuantity
        );
        assert_eq!(
            code(g.check_new_order(
                1,
                &order("A0010000001", "EURUSD", Some(Market::CnA), 1_000, px(1, 0)),
                b""
            )),
            RejectCode::UnknownMarket
        );
        assert_eq!(
            code(g.check_new_order(1, &order("A0010000001", "EURUSD", None, 6_000_000, px(1, 6)), b"")),
            RejectCode::InvalidQuantity
        );
        assert_eq!(
            code(g.check_new_order(1, &order("A0010000001", "600519", None, 2_000_000, px(1, 6)), b"")),
            RejectCode::InvalidQuantity
        );
        // Notional value: 168800 × 10^-2 × 10000 = 16,880,000 > 1,000,000.
        assert_eq!(
            code(g.check_new_order(1, &order("A0010000001", "600519", None, 10_000, px(168_800, 2)), b"")),
            RejectCode::InvalidQuantity
        );
        assert!(g
            .check_new_order(1, &order("A0010000001", "600519", None, 100, px(168_800, 2)), b"")
            .is_ok());
    }

    #[test]
    fn downstream_link_down_rejects() {
        let f = fixture(LimitsSection::default());
        f.links.set(0, false);
        assert_eq!(
            code(
                f.gate
                    .check_new_order(1, &order("A0010000001", "EURUSD", None, 1_000, px(1, 0)), b"")
            ),
            RejectCode::DownstreamUnavailable
        );
    }

    #[test]
    fn static_checks_ignore_the_path_to_order() {
        let f = fixture(LimitsSection::default());
        let g = &f.gate;
        let o = order("A0010000001", "600519", None, 100, px(168_800, 2));
        f.links.set(0, false);
        f.halts.set(MarketScope::One(Market::CnA), true);
        assert_eq!(g.check_static(1, &o, b"").unwrap(), Some(Market::CnA));
        assert_eq!(
            g.check_dispatchable(Some(Market::CnA)).unwrap_err().code,
            RejectCode::MarketHalted
        );
        assert_eq!(code(g.check_new_order(1, &o, b"")), RejectCode::MarketHalted);
        f.halts.set(MarketScope::All, false);
        assert_eq!(
            g.check_dispatchable(Some(Market::CnA)).unwrap_err().code,
            RejectCode::DownstreamUnavailable
        );
        f.links.set(0, true);
        assert!(g.check_dispatchable(Some(Market::CnA)).is_ok());
        assert_eq!(
            code(g.check_static(1, &order("A0010000005", "EURUSD", None, 1_000, px(1, 0)), b"")),
            RejectCode::AccountDisabled
        );
    }

    #[test]
    fn risk_readiness_is_per_market() {
        let f = fixture(LimitsSection::default());
        let g = &f.gate;
        // A-shares wait for their baseline; FX (off) and orders of an unresolved market do not.
        f.readiness.mark_market(0, Market::CnA, false);
        let err = g.check_dispatchable(Some(Market::CnA)).unwrap_err();
        assert_eq!(
            (err.code, err.text.as_str()),
            (RejectCode::ServiceNotReady, "risk engine not ready: market cna")
        );
        assert_eq!(
            code(g.check_new_order(1, &order("A0010000001", "600519", None, 100, px(168_800, 2)), b"")),
            RejectCode::ServiceNotReady
        );
        assert!(g.check_dispatchable(Some(Market::Fx)).is_ok());
        assert!(g.check_dispatchable(None).is_ok());
        // Cancels and replaces of an A-share order still pass the gate; the engine decides.
        let fa: FullAccount = "A0010000001".parse().unwrap();
        let mut orig = crate::order_cache::tests::sample(1, "c1");
        orig.market = Some(Market::CnA);
        orig.route_endpoint = 9;
        assert!(g.check_lifecycle(&fa, &orig).is_ok());
        f.readiness.mark_market(0, Market::CnA, true);
        assert!(g.check_dispatchable(Some(Market::CnA)).is_ok());
        // An engine that does not run holds every market.
        f.readiness.mark(0, false);
        assert_eq!(
            g.check_dispatchable(Some(Market::Fx)).unwrap_err().text,
            "risk engine not ready"
        );
    }

    #[test]
    fn trading_units_follow_the_market_parameters() {
        let f = fixture(LimitsSection::default());
        let g = &f.gate;
        let units =
            |side, ord_type, price: Price, qty| g.check_units(Market::CnA, "600519", side, ord_type, &price, qty);
        assert!(units(Side::Buy, OrdType::Limit, px(168_800, 2), 200).is_ok());
        assert_eq!(
            units(Side::Buy, OrdType::Limit, px(168_800, 2), 150).unwrap_err().code,
            RejectCode::InvalidQuantity
        );
        assert!(
            units(Side::Sell, OrdType::Limit, px(168_800, 2), 150).is_ok(),
            "odd lots may be sold"
        );
        assert_eq!(
            units(Side::Buy, OrdType::Limit, px(1_688_005, 3), 100)
                .unwrap_err()
                .code,
            RejectCode::InvalidPrice
        );
        assert!(
            units(Side::Buy, OrdType::Limit, px(1_688_000, 3), 100).is_ok(),
            "trailing zeros are on the tick"
        );
        assert!(units(Side::Buy, OrdType::Market, Price::ZERO, 100).is_ok());
        assert_eq!(
            units(Side::Buy, OrdType::Limit, px(168_800, 2), 2_000_000)
                .unwrap_err()
                .code,
            RejectCode::InvalidQuantity,
            "market cap"
        );
        let err = units(Side::Buy, OrdType::Limit, px(168_800, 2), 150).unwrap_err();
        assert_eq!(err.text, "qty 150 is not a multiple of lot 100");
    }

    #[test]
    fn queued_orders_are_checked_again_as_they_are_now() {
        let f = fixture(LimitsSection::default());
        let g = &f.gate;
        let mut rec = crate::order_cache::tests::sample(1, "c1");
        rec.market = Some(Market::CnA);
        rec.symbol = "600519".to_string();
        rec.price = px(168_800, 2);
        rec.qty = 100;
        f.links.set(0, false);
        assert!(g.recheck_queued(&rec).is_ok(), "the path to order does not matter");
        rec.qty = 150;
        assert_eq!(g.recheck_queued(&rec).unwrap_err().code, RejectCode::InvalidQuantity);
        rec.qty = 100;
        rec.symbol = "000001".to_string();
        assert_eq!(
            g.recheck_queued(&rec).unwrap_err().code,
            RejectCode::UnknownSymbol,
            "listed but disabled"
        );
        rec.symbol = "600519".to_string();
        rec.full_account = "A0010000005".parse().unwrap();
        assert_eq!(g.recheck_queued(&rec).unwrap_err().code, RejectCode::AccountDisabled);
    }

    #[test]
    fn lifecycle_and_replace_checks() {
        let f = fixture(LimitsSection::default());
        let g = &f.gate;
        let fa: FullAccount = "A0010000001".parse().unwrap();
        let mut orig = crate::order_cache::tests::sample(1, "c1");
        assert_eq!(
            g.check_lifecycle(&fa, &orig).unwrap_err().code,
            RejectCode::OrderNotFound
        );
        orig.route_endpoint = 9;
        assert!(g.check_lifecycle(&fa, &orig).is_ok());
        f.halts.set(MarketScope::One(Market::Fx), true);
        assert_eq!(
            g.check_lifecycle(&fa, &orig).unwrap_err().code,
            RejectCode::MarketHalted
        );
        f.halts.set(MarketScope::One(Market::Fx), false);
        orig.ord_status = kunlun_common::order_types::OrdStatus::Filled;
        assert_eq!(
            g.check_lifecycle(&fa, &orig).unwrap_err().code,
            RejectCode::OrderAlreadyClosed
        );
        orig.cum_qty = 4_000;
        assert_eq!(
            g.check_replace_change(&orig, &ReplaceChange::Qty(3_000))
                .unwrap_err()
                .code,
            RejectCode::InvalidQuantity
        );
        assert!(g.check_replace_change(&orig, &ReplaceChange::Qty(5_000)).is_ok());
        assert_eq!(
            g.check_replace_change(&orig, &ReplaceChange::Price(Price::ZERO))
                .unwrap_err()
                .code,
            RejectCode::InvalidPrice
        );
    }

    #[test]
    fn scope_parsing() {
        assert_eq!(MarketScope::parse("fx"), Some(MarketScope::One(Market::Fx)));
        assert_eq!(MarketScope::parse("ALL"), Some(MarketScope::All));
        assert_eq!(MarketScope::parse("xx"), None);
        assert_eq!(MarketScope::All.markets().len(), 2);
    }
}
