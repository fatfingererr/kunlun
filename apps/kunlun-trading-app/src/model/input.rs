//! Form input: parsing, validation, and market hints.
//!
//! Every check returns a [`FieldError`] code instead of text, so the interface can show it
//! in the current language. The checks mirror the ones the SDK and the server apply
//! (account format, symbol charset, positive limit price and quantity, non-zero `order_id`);
//! market conventions such as price decimals and whole lots for buys are only hints, never
//! blocking. The server assigns every ClOrdID, so no form asks for one.
//!
//! A-share quantities are typed in lots and sent in shares ([`super::lots`]). The new order form's
//! quantity belongs to the symbol it was typed for: once another symbol is recognised it is cleared,
//! so that no quantity meant for one instrument is sent for the next; a symbol that is still being
//! typed (not recognised yet) keeps it. The replace form's new quantity is cleared when the target
//! order counts in the other unit.

use std::str::FromStr;

use kunlun_client::common::market::{Exchange, SymbolShape};
use kunlun_client::common::wire::codec::validate_symbol;
use kunlun_client::{
    classify_symbol, FullAccount, Market, NewOrderRequest, OrdType, Price, ReplaceChange, Side, TimeInForce,
};

use super::lots::parse_lots;

/// Why a field cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldError {
    /// Empty
    Required,
    /// Not a 4 + 7 character account
    Account,
    /// Not a decimal number
    Price,
    /// Zero or negative
    NotPositive,
    /// Not a whole number greater than 0
    Qty,
    /// Not a number of lots greater than 0 with at most two decimals
    Lots,
    /// Symbol charset or length
    Symbol,
}

/// Parses an 11-character account (surrounding spaces ignored).
pub fn parse_account(s: &str) -> Result<FullAccount, FieldError> {
    let s = s.trim();
    if s.is_empty() {
        return Err(FieldError::Required);
    }
    FullAccount::from_str(s).map_err(|_| FieldError::Account)
}

/// Parses a decimal price that must be greater than 0.
pub fn parse_price(s: &str) -> Result<Price, FieldError> {
    let s = s.trim();
    if s.is_empty() {
        return Err(FieldError::Required);
    }
    let p = Price::from_str(s).map_err(|_| FieldError::Price)?;
    if p.is_positive() {
        Ok(p)
    } else {
        Err(FieldError::NotPositive)
    }
}

/// Decimal places of an A-share price as the window shows and sends it.
pub const CNA_PRICE_SCALE: u8 = 2;

/// An A-share price with [`CNA_PRICE_SCALE`] decimals (`1478` is `1478.00`); a price with more
/// significant decimals stays as it is (the server rejects it as off the 0.01 tick).
pub fn cna_price(p: Price) -> Price {
    p.rescale(CNA_PRICE_SCALE).unwrap_or(p)
}

/// Parses a quantity greater than 0.
pub fn parse_qty(s: &str) -> Result<u64, FieldError> {
    let s = s.trim();
    if s.is_empty() {
        return Err(FieldError::Required);
    }
    match s.parse::<u64>() {
        Ok(q) if q > 0 => Ok(q),
        _ => Err(FieldError::Qty),
    }
}

/// Parses a quantity in shares, typed in lots for A-shares (`cna`) and as a whole number
/// otherwise.
pub fn parse_qty_in(cna: bool, s: &str) -> Result<u64, FieldError> {
    if cna {
        parse_lots(s)
    } else {
        parse_qty(s)
    }
}

/// Checks a symbol (1–16 printable ASCII characters without `=` or `|`).
pub fn check_symbol(s: &str) -> Result<String, FieldError> {
    let s = s.trim();
    if s.is_empty() {
        return Err(FieldError::Required);
    }
    validate_symbol(s)
        .map(|_| s.to_string())
        .map_err(|_| FieldError::Symbol)
}

/// Whether an A-share price lies on the 0.01 tick ([`CNA_PRICE_SCALE`]), as the server checks it;
/// `1458.990` does, `1458.995` does not (the server rejects it as an invalid price).
pub fn on_cna_tick(p: &Price) -> bool {
    Price::new(1, CNA_PRICE_SCALE).is_some_and(|tick| p.is_multiple_of_tick(tick))
}

/// What the shape of a symbol says about its market.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SymbolHint {
    /// Nothing typed yet
    Empty,
    /// FX pair `BASE/QUOTE`
    Fx(String),
    /// A-share listed on this exchange
    CnA(Exchange),
    /// Shape not recognised
    Unknown,
}

impl SymbolHint {
    /// Market implied by the shape.
    pub fn market(&self) -> Option<Market> {
        match self {
            SymbolHint::Fx(_) => Some(Market::Fx),
            SymbolHint::CnA(_) => Some(Market::CnA),
            SymbolHint::Empty | SymbolHint::Unknown => None,
        }
    }
}

/// Classifies `symbol` with common's `classify_symbol`.
pub fn symbol_hint(symbol: &str) -> SymbolHint {
    let symbol = symbol.trim();
    if symbol.is_empty() {
        return SymbolHint::Empty;
    }
    match classify_symbol(symbol) {
        SymbolShape::CnA(ex) => SymbolHint::CnA(ex),
        SymbolShape::Fx { base, quote } => SymbolHint::Fx(format!(
            "{}/{}",
            String::from_utf8_lossy(&base),
            String::from_utf8_lossy(&quote)
        )),
        SymbolShape::Unknown => SymbolHint::Unknown,
    }
}

/// New order form state. The request carries no market: the server detects it from the
/// symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderForm {
    /// Symbol text
    pub symbol: String,
    /// Side
    pub side: Side,
    /// Order type; the window keeps the default, `Limit`
    pub ord_type: OrdType,
    /// Time in force; the window keeps the default, `Day` (ROD)
    pub tif: TimeInForce,
    /// Limit price text
    pub price: String,
    /// Quantity text: lots for an A-share symbol, units otherwise
    pub qty: String,
    /// Recognised symbol the quantity was typed for
    pub qty_symbol: Option<String>,
    /// The symbol field's suggestions from the instrument master are open: text was typed into the
    /// field and nothing was picked, left or escaped since
    pub suggesting: bool,
    /// The highlighted suggestion, which Enter picks
    pub highlight: usize,
    /// The pointer was over the suggestions in the last frame, which keeps them open while a click
    /// on one takes the focus from the field
    pub list_hovered: bool,
}

impl Default for OrderForm {
    fn default() -> Self {
        Self {
            symbol: String::new(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            price: String::new(),
            qty: String::new(),
            qty_symbol: None,
            suggesting: false,
            highlight: 0,
            list_hovered: false,
        }
    }
}

/// Field errors of the new order form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OrderFormErrors {
    /// Symbol
    pub symbol: Option<FieldError>,
    /// Limit price
    pub price: Option<FieldError>,
    /// Quantity
    pub qty: Option<FieldError>,
}

impl OrderForm {
    /// Puts `symbol` into the symbol field from elsewhere (a suggestion, a table, a task) and closes
    /// the suggestions.
    pub fn set_symbol(&mut self, symbol: String) {
        self.symbol = symbol;
        self.close_suggestions();
    }

    /// Closes the symbol field's suggestions.
    pub fn close_suggestions(&mut self) {
        self.suggesting = false;
        self.highlight = 0;
        self.list_hovered = false;
    }

    /// Puts `price` into the price field, written as the decimal it is.
    pub fn fill_price(&mut self, price: Price) {
        self.price = if self.cna() { cna_price(price) } else { price }.to_string();
    }

    /// Rewrites a valid A-share price with two decimals (after the field loses focus).
    pub fn tidy_price(&mut self) {
        if let (true, Ok(p)) = (self.cna(), parse_price(&self.price)) {
            self.price = cna_price(p).to_string();
        }
    }

    /// Whether the symbol is an A-share symbol, so the quantity is in lots.
    pub fn cna(&self) -> bool {
        symbol_hint(&self.symbol).market() == Some(Market::CnA)
    }

    /// Clears the quantity when the symbol recognised differs from the one it was typed for (see
    /// the module documentation).
    pub fn follow_symbol(&mut self) {
        if symbol_hint(&self.symbol).market().is_none() {
            return;
        }
        let symbol = self.symbol.trim();
        if self.qty_symbol.as_deref() == Some(symbol) {
            return;
        }
        if self.qty_symbol.is_some() {
            self.qty.clear();
        }
        self.qty_symbol = Some(symbol.to_string());
    }

    /// Parsed quantity in shares.
    pub fn qty_value(&self) -> Result<u64, FieldError> {
        parse_qty_in(self.cna(), &self.qty)
    }

    /// Parsed limit price; `None` for market orders.
    pub fn price_value(&self) -> Option<Result<Price, FieldError>> {
        let cna = self.cna();
        (self.ord_type == OrdType::Limit).then(|| parse_price(&self.price).map(|p| if cna { cna_price(p) } else { p }))
    }

    /// Builds the SDK request, or reports every invalid field.
    pub fn build(&self) -> Result<NewOrderRequest, OrderFormErrors> {
        let symbol = check_symbol(&self.symbol);
        let price = self.price_value().unwrap_or(Ok(Price::ZERO));
        let qty = self.qty_value();
        match (symbol, price, qty) {
            (Ok(symbol), Ok(price), Ok(qty)) => {
                let req = match self.ord_type {
                    OrdType::Limit => NewOrderRequest::limit(None, symbol, self.side, price, qty),
                    OrdType::Market => NewOrderRequest::market_order(None, symbol, self.side, qty),
                };
                Ok(req.with_tif(self.tif))
            }
            (symbol, price, qty) => Err(OrderFormErrors {
                symbol: symbol.err(),
                price: price.err(),
                qty: qty.err(),
            }),
        }
    }
}

/// What a replace changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChangeKind {
    /// New limit price
    #[default]
    Price,
    /// New total quantity
    Qty,
}

/// A target ClOrdID without surrounding spaces.
fn target_client_order_id(target: &str) -> Result<&str, FieldError> {
    let s = target.trim();
    if s.is_empty() {
        Err(FieldError::Required)
    } else {
        Ok(s)
    }
}

/// Replace form state. The target order is named by its ClOrdID, which the window resolves
/// to the order's `order_id` through the order list. A new quantity is typed in lots when the
/// target is an A-share order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReplaceForm {
    /// ClOrdID text of the target order
    pub target: String,
    /// What the replace changes
    pub change: ChangeKind,
    /// New price or quantity text
    pub value: String,
    /// Whether the last target found was an A-share order
    pub value_cna: Option<bool>,
}

impl ReplaceForm {
    /// The target ClOrdID without surrounding spaces.
    pub fn target_client_order_id(&self) -> Result<&str, FieldError> {
        target_client_order_id(&self.target)
    }

    /// The replace change; a new quantity of an A-share order (`cna`) is typed in lots and
    /// becomes shares.
    pub fn change_value(&self, cna: bool) -> Result<ReplaceChange, FieldError> {
        match self.change {
            ChangeKind::Price => {
                parse_price(&self.value).map(|p| ReplaceChange::Price(if cna { cna_price(p) } else { p }))
            }
            ChangeKind::Qty => parse_qty_in(cna, &self.value).map(ReplaceChange::Qty),
        }
    }

    /// Rewrites a valid new A-share price with two decimals (after the field loses focus).
    pub fn tidy_price(&mut self, cna: bool) {
        if self.change == ChangeKind::Price && cna {
            if let Ok(p) = parse_price(&self.value) {
                self.value = cna_price(p).to_string();
            }
        }
    }

    /// Clears a new quantity when the target found (`cna`: whether it is an A-share order)
    /// counts in another unit than the previous one.
    pub fn follow_unit(&mut self, cna: Option<bool>) {
        let Some(cna) = cna else {
            return;
        };
        if self.change == ChangeKind::Qty && self.value_cna.is_some_and(|c| c != cna) {
            self.value.clear();
        }
        self.value_cna = Some(cna);
    }

    /// Points the form at the order with this ClOrdID.
    pub fn select(&mut self, client_order_id: &str) {
        self.target = client_order_id.to_string();
    }
}

/// Cancel form state; the target order is named by its ClOrdID like in [`ReplaceForm`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CancelForm {
    /// ClOrdID text of the target order
    pub target: String,
}

impl CancelForm {
    /// The target ClOrdID without surrounding spaces.
    pub fn target_client_order_id(&self) -> Result<&str, FieldError> {
        target_client_order_id(&self.target)
    }

    /// Points the form at the order with this ClOrdID.
    pub fn select(&mut self, client_order_id: &str) {
        self.target = client_order_id.to_string();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_parse_to_mantissa_and_scale() {
        let p = parse_price("1.08345").unwrap();
        assert_eq!((p.mantissa, p.scale), (108_345, 5));
        let p = parse_price(" 1688.00 ").unwrap();
        assert_eq!((p.mantissa, p.scale), (168_800, 2));
        // The A-share tick is 0.01, whatever the decimals typed.
        for on in ["1688", "1688.5", "1688.00", "1458.990", "0.01"] {
            assert!(on_cna_tick(&parse_price(on).unwrap()), "{on}");
        }
        for off in ["1458.995", "0.001", "10.0001"] {
            assert!(!on_cna_tick(&parse_price(off).unwrap()), "{off}");
        }
        // A-share prices carry two decimals.
        assert_eq!(cna_price(parse_price("1478").unwrap()).to_string(), "1478.00");
        assert_eq!(cna_price(parse_price("1478.5").unwrap()).to_string(), "1478.50");
        assert_eq!(cna_price(parse_price("1458.990").unwrap()).to_string(), "1458.99");
        assert_eq!(
            cna_price(parse_price("1458.995").unwrap()).to_string(),
            "1458.995",
            "off the tick: left as typed"
        );
        let mut f = OrderForm {
            symbol: "600519".into(),
            price: "1478".into(),
            qty: "1".into(),
            ..OrderForm::default()
        };
        assert_eq!(
            f.build().unwrap().price,
            Price::new(147_800, 2).unwrap(),
            "sent with two decimals"
        );
        f.tidy_price();
        assert_eq!(f.price, "1478.00");
        f.fill_price(Price::new(14_576_600, 4).unwrap());
        assert_eq!(f.price, "1457.66");
        let fx = OrderForm {
            symbol: "EURUSD".into(),
            price: "1.1".into(),
            qty: "1000".into(),
            ..OrderForm::default()
        };
        assert_eq!(
            fx.build().unwrap().price,
            Price::new(11, 1).unwrap(),
            "FX prices stay as typed"
        );
        assert_eq!(parse_price(""), Err(FieldError::Required));
        assert_eq!(parse_price("0"), Err(FieldError::NotPositive));
        assert_eq!(parse_price("0.000"), Err(FieldError::NotPositive));
        assert_eq!(parse_price("-1.5"), Err(FieldError::NotPositive));
        assert_eq!(parse_price("1e5"), Err(FieldError::Price));
        assert_eq!(parse_price("1.2.3"), Err(FieldError::Price));
        assert_eq!(parse_price(".5"), Err(FieldError::Price));
        assert_eq!(parse_price("1,5"), Err(FieldError::Price));
    }

    #[test]
    fn quantities_accounts_and_symbols() {
        assert_eq!(parse_qty("100000"), Ok(100_000));
        assert_eq!(parse_qty("0"), Err(FieldError::Qty));
        assert_eq!(parse_qty("1.5"), Err(FieldError::Qty));
        assert_eq!(parse_qty(" "), Err(FieldError::Required));
        assert_eq!(parse_account(" A0010000001 ").unwrap().to_string(), "A0010000001");
        assert_eq!(parse_account("A001000001"), Err(FieldError::Account));
        assert_eq!(parse_account("A00100000x1"), Err(FieldError::Account));
        assert_eq!(check_symbol("EUR|USD"), Err(FieldError::Symbol));
        assert_eq!(check_symbol("ABCDEFGHIJKLMNOPQ"), Err(FieldError::Symbol));
    }

    #[test]
    fn symbol_shapes_give_market_hints() {
        assert_eq!(symbol_hint("600519"), SymbolHint::CnA(Exchange::Sse));
        assert_eq!(symbol_hint("000001"), SymbolHint::CnA(Exchange::Szse));
        assert_eq!(symbol_hint("EURUSD"), SymbolHint::Fx("EUR/USD".into()));
        assert_eq!(symbol_hint("ABCDEF"), SymbolHint::Unknown);
        assert_eq!(symbol_hint("  "), SymbolHint::Empty);
        assert_eq!(symbol_hint("EURUSD").market(), Some(Market::Fx));
        assert_eq!(symbol_hint("000001").market(), Some(Market::CnA));
        assert_eq!(symbol_hint("ABCDEF").market(), None);
    }

    #[test]
    fn order_form_builds_requests_or_lists_errors() {
        let mut f = OrderForm {
            symbol: "EURUSD".into(),
            price: "1.08345".into(),
            qty: "100000".into(),
            ..OrderForm::default()
        };
        let req = f.build().unwrap();
        assert_eq!(req.market, None);
        assert_eq!(req.ord_type, OrdType::Limit);
        assert_eq!((req.price.mantissa, req.price.scale), (108_345, 5));
        assert_eq!(req.tif, TimeInForce::Day);

        f.ord_type = OrdType::Market;
        f.price = "garbage".into();
        f.tif = TimeInForce::Ioc;
        let req = f.build().unwrap();
        assert_eq!(req.price, Price::ZERO);
        assert_eq!(req.market, None);
        assert_eq!(req.tif, TimeInForce::Ioc);

        // A filled-in price is the field's text and parses back to the same value.
        let mut filled = OrderForm::default();
        filled.fill_price(Price::new(171_000, 2).unwrap());
        assert_eq!(filled.price, "1710.00");
        assert_eq!(parse_price(&filled.price), Ok(Price::new(171_000, 2).unwrap()));

        let bad = OrderForm {
            symbol: String::new(),
            price: "0".into(),
            qty: "x".into(),
            ..OrderForm::default()
        };
        let errors = bad.build().unwrap_err();
        assert_eq!(errors.symbol, Some(FieldError::Required));
        assert_eq!(errors.price, Some(FieldError::NotPositive));
        assert_eq!(errors.qty, Some(FieldError::Qty));
    }

    #[test]
    fn a_share_orders_are_typed_in_lots_and_sent_in_shares() {
        let mut f = OrderForm {
            symbol: "600519".into(),
            price: "1700.00".into(),
            qty: "1".into(),
            ..OrderForm::default()
        };
        assert!(f.cna());
        assert_eq!(f.build().unwrap().qty, 100);
        f.qty = "5".into();
        assert_eq!(f.build().unwrap().qty, 500);
        f.qty = "1.5".into();
        assert_eq!(
            f.build().unwrap_err().qty,
            Some(FieldError::Lots),
            "lots are whole numbers"
        );
        f.qty = "1.234".into();
        assert_eq!(f.build().unwrap_err().qty, Some(FieldError::Lots));
        f.qty = "0".into();
        assert_eq!(f.build().unwrap_err().qty, Some(FieldError::Lots));
        // FX quantities stay whole units.
        let fx = OrderForm {
            symbol: "EURUSD".into(),
            price: "1.08345".into(),
            qty: "100000".into(),
            ..OrderForm::default()
        };
        assert!(!fx.cna());
        assert_eq!(fx.build().unwrap().qty, 100_000);
        assert_eq!(
            OrderForm {
                qty: "1.5".into(),
                ..fx
            }
            .build()
            .unwrap_err()
            .qty,
            Some(FieldError::Qty)
        );

        // The quantity belongs to the symbol recognised: kept while it is being typed, cleared when
        // it is another one.
        let mut f = OrderForm {
            qty: "5".into(),
            ..OrderForm::default()
        };
        for typed in ["6", "6005", "600519"] {
            f.symbol = typed.into();
            f.follow_symbol();
            assert_eq!(f.qty, "5", "{typed}");
        }
        assert_eq!(f.qty_symbol.as_deref(), Some("600519"));
        f.symbol = " 600519 ".into();
        f.follow_symbol();
        assert_eq!(f.qty, "5", "the same symbol");
        f.symbol = "000001".into();
        f.follow_symbol();
        assert_eq!(f.qty, "", "another symbol starts without a quantity");
        f.qty = "3".into();
        f.symbol = "EURUSD".into();
        f.follow_symbol();
        assert_eq!((f.qty.as_str(), f.qty_symbol.as_deref()), ("", Some("EURUSD")));
        // Typed back to the symbol it was: what is in between is no symbol.
        f.qty = "100000".into();
        f.symbol = "EURU".into();
        f.follow_symbol();
        f.symbol = "EURUSD".into();
        f.follow_symbol();
        assert_eq!(f.qty, "100000");
    }

    #[test]
    fn replace_and_cancel_forms_target_and_change() {
        let mut f = ReplaceForm {
            target: " Nrcrr9idbTdz ".into(),
            value: "1.1".into(),
            ..ReplaceForm::default()
        };
        assert_eq!(f.target_client_order_id(), Ok("Nrcrr9idbTdz"));
        assert!(matches!(f.change_value(false), Ok(ReplaceChange::Price(p)) if p.mantissa == 11 && p.scale == 1));
        assert!(
            matches!(f.change_value(true), Ok(ReplaceChange::Price(p)) if p.mantissa == 110 && p.scale == 2),
            "an A-share price carries two decimals"
        );
        f.change = ChangeKind::Qty;
        assert_eq!(f.change_value(false), Err(FieldError::Qty));
        assert_eq!(
            f.change_value(true),
            Err(FieldError::Lots),
            "lots of an A-share order are whole numbers"
        );
        f.value = "3".into();
        assert_eq!(
            f.change_value(true),
            Ok(ReplaceChange::Qty(300)),
            "3 lots of an A-share order"
        );
        f.value = "500".into();
        assert_eq!(f.change_value(false), Ok(ReplaceChange::Qty(500)));
        assert_eq!(f.change_value(true), Ok(ReplaceChange::Qty(50_000)));
        // A target in another unit clears the new quantity.
        f.follow_unit(Some(true));
        assert_eq!(f.value, "500");
        f.follow_unit(None);
        f.follow_unit(Some(false));
        assert_eq!(f.value, "");
        f.change = ChangeKind::Price;
        f.value = "1.2".into();
        f.follow_unit(Some(true));
        assert_eq!(f.value, "1.2", "a new price is kept");
        f.select("Cpt4A1mSvhQB");
        assert_eq!(f.target_client_order_id(), Ok("Cpt4A1mSvhQB"));
        f.target = " ".into();
        assert_eq!(f.target_client_order_id(), Err(FieldError::Required));

        let mut c = CancelForm::default();
        assert_eq!(c.target_client_order_id(), Err(FieldError::Required));
        c.select("Nrcrr9idbTdz");
        assert_eq!(c.target_client_order_id(), Ok("Nrcrr9idbTdz"));
    }
}
