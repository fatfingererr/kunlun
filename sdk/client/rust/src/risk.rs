//! Risk control as a client sees it: the plan the account service answers to query kind 10, the
//! notification that it changed (kind 6), and the orders the risk engine refused.
//!
//! | What | On the wire | In the SDK |
//! |---|---|---|
//! | The plan | `Query{kind: 10}`, answered with body kind 8 | [`QueryResult::risk_plan`](crate::QueryResult::risk_plan): a [`RiskPlan`] |
//! | The plan changed | `Notification{kind: 6}`, `risk plan changed day=2026-11-10 version=8` | [`is_risk_changed`], [`risk_changed`] |
//! | A refused order | `OrderStatus` or `Reject` with code 5015–5019 (or 6000) and an English text | [`RiskRefusal::parse`] |
//!
//! The account service sends notification kind 6 to every session of the account after a
//! manager changed its settings or a new risk day started; a client reads query kind 10 again
//! (the notification is a signal, not something to show).
//!
//! # Refusals
//!
//! The text of a risk refusal is machine-readable: `risk: <kind>` followed by `key=value` words
//! separated by single spaces; a refusal at the release of an order of the off-hours queue starts
//! with `release: `. Quantities are integers (shares for A-shares, base-currency units for FX),
//! amounts decimal strings in the currency of their pool.
//!
//! | Code | [`RiskRefusalKind`] | Text |
//! |---|---|---|
//! | 5015 | [`DayLimit`](RiskRefusalKind::DayLimit) | `risk: day_limit ccy=CNY market=cna used=507850.00 limit=600000.00 order=850000.00` |
//! | 5016 | [`AboveUpper`](RiskRefusalKind::AboveUpper) | `risk: above_upper market=cna symbol=600519 qty=2300 working=300 order=800 upper=3000` |
//! | 5017 | [`BelowLower`](RiskRefusalKind::BelowLower) | `risk: below_lower market=fx symbol=GBPUSD qty=0 working=0 order=10000 lower=0` |
//! | 5018 | [`NotSellable`](RiskRefusalKind::NotSellable) | `risk: not_sellable market=cna symbol=600519 sellable=800 order=1200` |
//! | 5019 | [`MarketOrder`](RiskRefusalKind::MarketOrder) | `risk: market_order market=fx side=buy` |
//! | 6000 | [`NotReady`](RiskRefusalKind::NotReady) | `risk engine not ready: baseline pending`, `risk engine not ready: market cna`, `risk engine not ready` |
//! | 6000 | [`EngineError`](RiskRefusalKind::EngineError) | `risk engine error: <detail>` |
//!
//! `used` and `limit` are the use and the limit of the currency's pool, `order` the order's use
//! of it (5015) or the order's quantity (5016–5018); `qty` is the position now (signed),
//! `working` the open quantity of the working orders on the same side (buys for 5016, sells for
//! 5017), `upper` and `lower` the inventory levels, `sellable` what the market's own rule still
//! lets the account sell (A-shares T+1). Parsing is tolerant: unknown keys are skipped, keys may
//! come in any order, a missing or unreadable value leaves its field `None`, and the symbol may
//! also stand alone without `symbol=`. [`RiskRefusal::describe`](crate::RiskRefusal::describe)
//! gives the sentence to show, such as `超过库存上限（600519）：上限 3,000 股，目前 2,300 股，在途买入
//! 300 股，本单 800 股`.
//!
//! ```
//! use kunlun_client::{ Lang, RiskRefusal, RiskRefusalKind };
//!
//! let r = RiskRefusal::parse(5018, "risk: not_sellable market=cna symbol=600519 sellable=800 order=1200").unwrap();
//! assert_eq!((r.kind, r.sellable, r.order_qty), (RiskRefusalKind::NotSellable, Some(800), Some(1200)));
//! assert_eq!(r.describe(Lang::ZhCn), "可卖数量不足（600519）：可卖 800 股，本单 1,200 股");
//! ```

use kunlun_common::error::RejectCode;
use kunlun_common::market::Market;
use kunlun_common::order_types::Side;
use kunlun_common::position::{Amount, Ccy};
use kunlun_common::wire::client::{Notification, NotificationKind};

pub use kunlun_common::risk::{RiskChanged, RiskPlan};

use crate::queue::RELEASE_REJECT_PREFIX;

/// Notification kind of [`RiskChanged`]: the account's risk plan changed.
pub const RISK_CHANGED_KIND: u16 = NotificationKind::RiskChanged as u16;

/// Leading words of a refusal of the risk rules.
pub const RISK_TEXT_PREFIX: &str = "risk:";
/// Leading words of a 6000 text while the risk engine has no baseline for the order's market.
pub const NOT_READY_PREFIX: &str = "risk engine not ready";
/// Leading words of a 6000 text after an error of the risk engine.
pub const ENGINE_ERROR_PREFIX: &str = "risk engine error";
/// Reason of a [`RiskRefusalKind::NotReady`] while the day's baseline has not arrived.
pub const BASELINE_PENDING: &str = "baseline pending";

/// Whether `n` says the account's risk plan changed (notification kind 6).
pub fn is_risk_changed(n: &Notification) -> bool {
    n.kind == RISK_CHANGED_KIND
}

/// The risk day and settings version a notification kind 6 names; `None` for any other
/// notification and for a kind 6 whose text cannot be read (read the plan again anyway).
pub fn risk_changed(n: &Notification) -> Option<RiskChanged> {
    if is_risk_changed(n) {
        RiskChanged::parse(&n.text)
    } else {
        None
    }
}

/// Why the risk engine refused an order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RiskRefusalKind {
    /// 5015: the order's use of its currency's pool would take the day's use above the limit
    DayLimit,
    /// 5016: a buy would take the position, with the working buys, above the upper level
    AboveUpper,
    /// 5017: a sell would take the position, with the working sells, below the lower level
    BelowLower,
    /// 5018: a sell exceeds what the market's own rule lets the account sell now
    NotSellable,
    /// 5019: the market's rules do not take this market order
    MarketOrder,
    /// 6000: the risk engine has no baseline yet (for the day, or for the order's market); try
    /// again shortly
    NotReady,
    /// 6000: the risk engine failed; try again shortly
    EngineError,
}

impl RiskRefusalKind {
    /// Every kind.
    pub const ALL: [RiskRefusalKind; 7] = [
        RiskRefusalKind::DayLimit,
        RiskRefusalKind::AboveUpper,
        RiskRefusalKind::BelowLower,
        RiskRefusalKind::NotSellable,
        RiskRefusalKind::MarketOrder,
        RiskRefusalKind::NotReady,
        RiskRefusalKind::EngineError,
    ];

    /// The reject code.
    pub const fn reject_code(self) -> RejectCode {
        match self {
            RiskRefusalKind::DayLimit => RejectCode::RiskDayLimit,
            RiskRefusalKind::AboveUpper => RejectCode::RiskAboveUpper,
            RiskRefusalKind::BelowLower => RejectCode::RiskBelowLower,
            RiskRefusalKind::NotSellable => RejectCode::RiskNotSellable,
            RiskRefusalKind::MarketOrder => RejectCode::RiskMarketOrder,
            RiskRefusalKind::NotReady | RiskRefusalKind::EngineError => RejectCode::ServiceNotReady,
        }
    }

    /// The reject code as a number: 5015–5019, 6000.
    pub const fn code(self) -> u16 {
        self.reject_code().as_u16()
    }

    /// The kind of a reject code of the risk rules (5015–5019); `None` for any other code, 6000
    /// included (its kind depends on the text).
    pub const fn from_code(code: u16) -> Option<Self> {
        match code {
            5015 => Some(RiskRefusalKind::DayLimit),
            5016 => Some(RiskRefusalKind::AboveUpper),
            5017 => Some(RiskRefusalKind::BelowLower),
            5018 => Some(RiskRefusalKind::NotSellable),
            5019 => Some(RiskRefusalKind::MarketOrder),
            _ => None,
        }
    }

    /// The word after `risk:` in the text: `day_limit`, `above_upper`, `below_lower`,
    /// `not_sellable`, `market_order`; `None` for the 6000 kinds.
    pub const fn text_word(self) -> Option<&'static str> {
        match self {
            RiskRefusalKind::DayLimit => Some("day_limit"),
            RiskRefusalKind::AboveUpper => Some("above_upper"),
            RiskRefusalKind::BelowLower => Some("below_lower"),
            RiskRefusalKind::NotSellable => Some("not_sellable"),
            RiskRefusalKind::MarketOrder => Some("market_order"),
            RiskRefusalKind::NotReady | RiskRefusalKind::EngineError => None,
        }
    }

    /// Whether the same order may succeed when sent again unchanged (the 6000 kinds).
    pub const fn is_retryable(self) -> bool {
        matches!(self, RiskRefusalKind::NotReady | RiskRefusalKind::EngineError)
    }
}

/// An order the risk engine refused, read from the code and text of the `OrderStatus` or
/// `Reject` that answered it.
///
/// Fields the text does not carry, or carries in a form that cannot be read, are `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RiskRefusal {
    /// Why
    pub kind: RiskRefusalKind,
    /// Refused when the off-hours queue sent the order (the text starts with `release: `)
    pub released: bool,
    /// Market of the order (`market=`, or the market a 6000 names)
    pub market: Option<Market>,
    /// Symbol (`symbol=`, or the word standing alone after the kind)
    pub symbol: Option<String>,
    /// Currency of the pool (`ccy=`, 5015)
    pub ccy: Option<Ccy>,
    /// The pool's use so far (`used=`, 5015)
    pub used: Option<Amount>,
    /// The pool's limit (`limit=`, 5015)
    pub limit: Option<Amount>,
    /// The order's use of the pool (`order=`, 5015)
    pub order_amount: Option<Amount>,
    /// Position now, signed (`qty=`, 5016, 5017)
    pub qty: Option<i64>,
    /// Open quantity of the working orders on the order's side (`working=`, 5016, 5017)
    pub working: Option<i64>,
    /// Quantity of the order (`order=`, 5016–5018)
    pub order_qty: Option<i64>,
    /// Upper inventory level (`upper=`, 5016)
    pub upper: Option<i64>,
    /// Lower inventory level (`lower=`, 5017)
    pub lower: Option<i64>,
    /// What the account can still sell (`sellable=`, 5018)
    pub sellable: Option<i64>,
    /// Side of the market order (`side=`, 5019)
    pub side: Option<Side>,
    /// What follows the kind: the words after `risk: <kind>` (5015–5019), or the reason after the
    /// colon of a 6000 text (`baseline pending`, `market cna`, an error); empty when none
    pub detail: String,
}

impl RiskRefusal {
    /// A refusal of `kind` without any field.
    fn empty(kind: RiskRefusalKind, released: bool) -> Self {
        RiskRefusal {
            kind,
            released,
            market: None,
            symbol: None,
            ccy: None,
            used: None,
            limit: None,
            order_amount: None,
            qty: None,
            working: None,
            order_qty: None,
            upper: None,
            lower: None,
            sellable: None,
            side: None,
            detail: String::new(),
        }
    }

    /// The refusal a reject `code` with `text` stands for: every code 5015–5019, and a 6000 whose
    /// text starts with `risk engine not ready` or `risk engine error`; `None` for any other
    /// rejection (another 6000, such as an order being released, included).
    pub fn parse(code: u16, text: &str) -> Option<Self> {
        let text = text.trim();
        let (released, text) = match text.strip_prefix(RELEASE_REJECT_PREFIX) {
            Some(rest) => (true, rest.trim()),
            None => (false, text),
        };
        if let Some(kind) = RiskRefusalKind::from_code(code) {
            return Some(Self::parse_rule(kind, released, text));
        }
        if code != RejectCode::ServiceNotReady.as_u16() {
            return None;
        }
        let (kind, rest) = if let Some(rest) = text.strip_prefix(NOT_READY_PREFIX) {
            (RiskRefusalKind::NotReady, rest)
        } else {
            (RiskRefusalKind::EngineError, text.strip_prefix(ENGINE_ERROR_PREFIX)?)
        };
        if !(rest.is_empty() || rest.starts_with(':')) {
            return None;
        }
        let detail = rest.trim_start_matches(':').trim().to_string();
        let market = match detail.split_once(' ') {
            Some(("market", m)) if kind == RiskRefusalKind::NotReady => Market::parse(m),
            _ => None,
        };
        Some(RiskRefusal {
            market,
            detail,
            ..RiskRefusal::empty(kind, released)
        })
    }

    /// The fields of a refusal of the risk rules from the text after `release: `.
    fn parse_rule(kind: RiskRefusalKind, released: bool, text: &str) -> Self {
        let mut r = RiskRefusal::empty(kind, released);
        let rest = text.strip_prefix(RISK_TEXT_PREFIX).unwrap_or(text).trim_start();
        let mut words = rest.split_whitespace().peekable();
        if words
            .peek()
            .is_some_and(|w| RiskRefusalKind::ALL.iter().any(|k| k.text_word() == Some(*w)))
        {
            words.next();
        }
        let mut detail = Vec::new();
        let mut bare = None;
        for word in words {
            detail.push(word);
            match word.split_once('=') {
                Some(("market", v)) => r.market = Market::parse(v),
                Some(("symbol", v)) if !v.is_empty() => r.symbol = Some(v.to_string()),
                Some(("ccy", v)) => r.ccy = Ccy::new(v).ok(),
                Some(("used", v)) => r.used = v.parse().ok(),
                Some(("limit", v)) => r.limit = v.parse().ok(),
                Some(("order", v)) if kind == RiskRefusalKind::DayLimit => r.order_amount = v.parse().ok(),
                Some(("order", v)) => r.order_qty = v.parse().ok(),
                Some(("qty", v)) => r.qty = v.parse().ok(),
                Some(("working", v)) => r.working = v.parse().ok(),
                Some(("upper", v)) => r.upper = v.parse().ok(),
                Some(("lower", v)) => r.lower = v.parse().ok(),
                Some(("sellable", v)) => r.sellable = v.parse().ok(),
                Some(("side", v)) => {
                    r.side = match v {
                        "buy" => Some(Side::Buy),
                        "sell" => Some(Side::Sell),
                        _ => None,
                    };
                }
                Some(_) => {}
                None if bare.is_none() => bare = Some(word.to_string()),
                None => {}
            }
        }
        if r.symbol.is_none() {
            r.symbol = bare;
        }
        r.detail = detail.join(" ");
        r
    }

    /// Whether the order was refused while the day's baseline had not arrived.
    pub fn is_baseline_pending(&self) -> bool {
        self.kind == RiskRefusalKind::NotReady && self.detail == BASELINE_PENDING
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn amount(s: &str) -> Option<Amount> {
        Some(s.parse().unwrap())
    }

    #[test]
    fn rule_refusals_give_their_fields() {
        let r = RiskRefusal::parse(
            5015,
            "risk: day_limit ccy=CNY market=cna used=507850.00 limit=600000.00 order=850000.00",
        )
        .unwrap();
        assert_eq!(
            r,
            RiskRefusal {
                market: Some(Market::CnA),
                ccy: Some(Ccy::CNY),
                used: amount("507850"),
                limit: amount("600000"),
                order_amount: amount("850000"),
                detail: "ccy=CNY market=cna used=507850.00 limit=600000.00 order=850000.00".into(),
                ..RiskRefusal::empty(RiskRefusalKind::DayLimit, false)
            }
        );
        let r = RiskRefusal::parse(
            5016,
            "risk: above_upper market=cna symbol=600519 qty=2300 working=300 order=800 upper=3000",
        )
        .unwrap();
        assert_eq!(
            (
                r.kind,
                r.market,
                r.symbol.as_deref(),
                r.qty,
                r.working,
                r.order_qty,
                r.upper,
                r.order_amount
            ),
            (
                RiskRefusalKind::AboveUpper,
                Some(Market::CnA),
                Some("600519"),
                Some(2300),
                Some(300),
                Some(800),
                Some(3000),
                None
            )
        );
        let r = RiskRefusal::parse(
            5017,
            "risk: below_lower market=fx symbol=GBPUSD qty=0 working=0 order=10000 lower=0",
        )
        .unwrap();
        assert_eq!(
            (
                r.kind,
                r.market,
                r.symbol.as_deref(),
                r.qty,
                r.working,
                r.order_qty,
                r.lower
            ),
            (
                RiskRefusalKind::BelowLower,
                Some(Market::Fx),
                Some("GBPUSD"),
                Some(0),
                Some(0),
                Some(10_000),
                Some(0)
            )
        );
        let r = RiskRefusal::parse(
            5018,
            "risk: not_sellable market=cna symbol=600519 sellable=800 order=1200",
        )
        .unwrap();
        assert_eq!(
            (r.kind, r.sellable, r.order_qty, r.released),
            (RiskRefusalKind::NotSellable, Some(800), Some(1200), false)
        );
        let r = RiskRefusal::parse(5019, "risk: market_order market=fx side=buy").unwrap();
        assert_eq!(
            (r.kind, r.market, r.side, r.symbol),
            (RiskRefusalKind::MarketOrder, Some(Market::Fx), Some(Side::Buy), None)
        );
        assert_eq!(
            RiskRefusal::parse(5019, "risk: market_order market=cna side=sell")
                .unwrap()
                .side,
            Some(Side::Sell)
        );
        // Negative levels and positions of a short position.
        let r = RiskRefusal::parse(
            5017,
            "risk: below_lower market=fx symbol=USDJPY qty=-50000 working=10000 order=50000 lower=-100000",
        )
        .unwrap();
        assert_eq!((r.qty, r.lower), (Some(-50_000), Some(-100_000)));
    }

    #[test]
    fn parsing_tolerates_the_release_prefix_order_unknown_and_missing_keys() {
        let r = RiskRefusal::parse(
            5016,
            "release: risk: above_upper market=cna symbol=600519 qty=2300 working=300 order=800 upper=3000",
        )
        .unwrap();
        assert!(r.released);
        assert_eq!((r.symbol.as_deref(), r.upper), (Some("600519"), Some(3000)));
        // Keys in another order, an unknown key, and a missing one.
        let r = RiskRefusal::parse(
            5016,
            "risk: above_upper upper=3000 future=1 order=800 symbol=600519 market=cna",
        )
        .unwrap();
        assert_eq!(
            (r.upper, r.order_qty, r.qty, r.working, r.market),
            (Some(3000), Some(800), None, None, Some(Market::CnA))
        );
        // The symbol standing alone after the market.
        let r = RiskRefusal::parse(5018, "risk: not_sellable market=cna 600519 sellable=800").unwrap();
        assert_eq!(
            (r.symbol.as_deref(), r.sellable, r.order_qty),
            (Some("600519"), Some(800), None)
        );
        let r = RiskRefusal::parse(5017, "risk: below_lower market=fx GBPUSD qty=0 working=0 lower=0").unwrap();
        assert_eq!(r.symbol.as_deref(), Some("GBPUSD"));
        // Unreadable values leave their fields empty; the code decides the kind.
        let r = RiskRefusal::parse(5015, "risk: day_limit ccy=cny used=lots limit=600000.00 market=nyse").unwrap();
        assert_eq!(
            (r.kind, r.ccy, r.used, r.limit, r.market),
            (RiskRefusalKind::DayLimit, None, None, amount("600000"), None)
        );
        let r = RiskRefusal::parse(5016, "").unwrap();
        assert_eq!(r, RiskRefusal::empty(RiskRefusalKind::AboveUpper, false));
        let r = RiskRefusal::parse(5019, "  market_order side=hold  ").unwrap();
        assert_eq!(
            (r.kind, r.side, r.symbol),
            (RiskRefusalKind::MarketOrder, None, None),
            "the kind word is not a symbol"
        );
    }

    #[test]
    fn service_not_ready_is_a_risk_refusal_only_with_its_text() {
        let r = RiskRefusal::parse(6000, "risk engine not ready: baseline pending").unwrap();
        assert_eq!(
            (r.kind, r.detail.as_str(), r.market, r.released),
            (RiskRefusalKind::NotReady, BASELINE_PENDING, None, false)
        );
        assert!(r.is_baseline_pending() && r.kind.is_retryable());
        let r = RiskRefusal::parse(6000, "release: risk engine not ready: market cna").unwrap();
        assert_eq!(
            (r.kind, r.market, r.released, r.is_baseline_pending()),
            (RiskRefusalKind::NotReady, Some(Market::CnA), true, false)
        );
        let r = RiskRefusal::parse(6000, "risk engine not ready").unwrap();
        assert_eq!((r.kind, r.detail.as_str()), (RiskRefusalKind::NotReady, ""));
        let r = RiskRefusal::parse(6000, "risk engine error: wal write failed").unwrap();
        assert_eq!(
            (r.kind, r.detail.as_str(), r.market),
            (RiskRefusalKind::EngineError, "wal write failed", None)
        );
        for (code, text) in [
            (6000, "order is being released; retry"),
            (6000, "risk engine not readyness"),
            (6000, "account service not ready"),
            (6001, "risk engine not ready: baseline pending"),
            (5010, "risk: day_limit ccy=CNY"),
            (5009, "market closed: only day limit orders are queued"),
            (0, ""),
        ] {
            assert_eq!(RiskRefusal::parse(code, text), None, "{code} {text:?}");
        }
    }

    #[test]
    fn kinds_map_to_their_codes() {
        let codes: Vec<u16> = RiskRefusalKind::ALL.iter().map(|k| k.code()).collect();
        assert_eq!(codes, [5015, 5016, 5017, 5018, 5019, 6000, 6000]);
        for k in RiskRefusalKind::ALL {
            assert_eq!(
                RiskRefusalKind::from_code(k.code()).is_some(),
                !k.is_retryable(),
                "{k:?}"
            );
            if let Some(word) = k.text_word() {
                assert_eq!(RiskRefusalKind::from_code(k.code()), Some(k));
                assert_eq!(k.reject_code().slug(), format!("risk_{word}"));
            }
        }
        assert_eq!(RiskRefusalKind::from_code(5010), None);
        assert_eq!(RiskRefusalKind::from_code(6000), None);
    }

    #[test]
    fn notification_kind_6_names_the_new_plan() {
        let changed = RiskChanged {
            day: "2026-11-10".parse().unwrap(),
            version: 8,
        };
        let n = changed.notification(1);
        assert!(is_risk_changed(&n));
        assert_eq!(risk_changed(&n), Some(changed));
        let unreadable = Notification {
            text: "risk plan changed".into(),
            ..n.clone()
        };
        assert!(is_risk_changed(&unreadable));
        assert_eq!(risk_changed(&unreadable), None);
        let info = Notification {
            kind: NotificationKind::Info as u16,
            ..n
        };
        assert!(!is_risk_changed(&info));
        assert_eq!(risk_changed(&info), None, "the kind decides, not the text");
        assert_eq!(RISK_CHANGED_KIND, 6);
    }
}
