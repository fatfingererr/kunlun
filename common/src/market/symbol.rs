//! Instrument symbol shape detection: distinguish A-shares from FX by symbol alone,
//! without an instrument master file.
//!
//! | Shape | Classification |
//! |---|---|
//! | Six digits | A-shares: `60` or `68` prefix for SSE; `00` or `30` for SZSE |
//! | Six uppercase letters, with distinct ISO 4217 currencies in the first and last three positions | FX |
//!
//! These shapes are mutually exclusive. All other symbols, including six-digit symbols
//! with an unlisted prefix (including B-share `90` and `20` prefixes), are
//! [`SymbolShape::Unknown`]; callers decide whether to
//! reject the order or consult an override table.

use super::{Exchange, Market};

/// Instrument symbol shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolShape {
    /// China equity with its exchange.
    CnA(Exchange),
    /// FX currency pair.
    Fx {
        /// Base currency.
        base: [u8; 3],
        /// Quote currency.
        quote: [u8; 3],
    },
    /// Shape does not identify an instrument class.
    Unknown,
}

impl SymbolShape {
    /// Corresponding market.
    pub fn market(&self) -> Option<Market> {
        match self {
            SymbolShape::CnA(_) => Some(Market::CnA),
            SymbolShape::Fx { .. } => Some(Market::Fx),
            SymbolShape::Unknown => None,
        }
    }

    /// Corresponding exchange (China equities only).
    pub fn exchange(&self) -> Option<Exchange> {
        match self {
            SymbolShape::CnA(ex) => Some(*ex),
            _ => None,
        }
    }

    /// FX quote currency code.
    pub fn quote_currency(&self) -> Option<&str> {
        match self {
            SymbolShape::Fx { quote, .. } => std::str::from_utf8(quote).ok(),
            _ => None,
        }
    }
}

/// Classifies a symbol by its shape.
///
/// ```
/// use kunlun_common::market::{ classify_symbol, Exchange, Market, SymbolShape };
///
/// assert_eq!(classify_symbol("600519"), SymbolShape::CnA(Exchange::Sse));
/// assert_eq!(classify_symbol("EURUSD").market(), Some(Market::Fx));
/// assert_eq!(classify_symbol("ABCDEF"), SymbolShape::Unknown);
/// ```
pub fn classify_symbol(symbol: &str) -> SymbolShape {
    let b = symbol.as_bytes();
    if b.len() != 6 {
        return SymbolShape::Unknown;
    }
    if b.iter().all(u8::is_ascii_digit) {
        return match &b[..2] {
            b"60" | b"68" => SymbolShape::CnA(Exchange::Sse),
            b"00" | b"30" => SymbolShape::CnA(Exchange::Szse),
            _ => SymbolShape::Unknown,
        };
    }
    if b.iter().all(u8::is_ascii_uppercase) {
        let base = [b[0], b[1], b[2]];
        let quote = [b[3], b[4], b[5]];
        if base != quote && is_iso4217(&base) && is_iso4217(&quote) {
            return SymbolShape::Fx { base, quote };
        }
    }
    SymbolShape::Unknown
}

/// Supported ISO 4217 currency codes, including precious metals `XAU`, `XAG`, `XPT`, and `XPD`.
const ISO_4217: &[&[u8; 3]] = &[
    b"AED", b"ARS", b"AUD", b"BGN", b"BHD", b"BRL", b"CAD", b"CHF", b"CLP", b"CNH", b"CNY", b"COP", b"CZK", b"DKK",
    b"EGP", b"EUR", b"GBP", b"HKD", b"HUF", b"IDR", b"ILS", b"INR", b"ISK", b"JPY", b"KRW", b"KWD", b"MXN", b"MYR",
    b"NOK", b"NZD", b"PEN", b"PHP", b"PLN", b"QAR", b"RON", b"RUB", b"SAR", b"SEK", b"SGD", b"THB", b"TRY", b"USD",
    b"VND", b"ZAR", b"XAG", b"XAU", b"XPD", b"XPT",
];

/// Whether a code is a supported ISO 4217 currency.
pub fn is_iso4217(code: &[u8; 3]) -> bool {
    ISO_4217.contains(&code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cna_prefixes() {
        assert_eq!(classify_symbol("600519"), SymbolShape::CnA(Exchange::Sse));
        assert_eq!(classify_symbol("688981"), SymbolShape::CnA(Exchange::Sse));
        assert_eq!(classify_symbol("900901"), SymbolShape::Unknown);
        assert_eq!(classify_symbol("000001"), SymbolShape::CnA(Exchange::Szse));
        assert_eq!(classify_symbol("300750"), SymbolShape::CnA(Exchange::Szse));
        assert_eq!(classify_symbol("200002"), SymbolShape::Unknown);
        assert_eq!(classify_symbol("830799"), SymbolShape::Unknown);
        assert_eq!(classify_symbol("60051"), SymbolShape::Unknown);
        assert_eq!(classify_symbol("6005190"), SymbolShape::Unknown);
    }

    #[test]
    fn fx_pairs() {
        let s = classify_symbol("EURUSD");
        assert_eq!(
            s,
            SymbolShape::Fx {
                base: *b"EUR",
                quote: *b"USD"
            }
        );
        assert_eq!(s.quote_currency(), Some("USD"));
        assert_eq!(classify_symbol("USDJPY").market(), Some(Market::Fx));
        assert_eq!(classify_symbol("XAUUSD").market(), Some(Market::Fx));
        assert_eq!(classify_symbol("USDUSD"), SymbolShape::Unknown);
        assert_eq!(classify_symbol("eurusd"), SymbolShape::Unknown);
        assert_eq!(classify_symbol("EURXYZ"), SymbolShape::Unknown);
        assert_eq!(classify_symbol("EUR/USD"), SymbolShape::Unknown);
    }

    #[test]
    fn shapes_are_disjoint() {
        assert_eq!(classify_symbol("60EURX"), SymbolShape::Unknown);
        assert_eq!(classify_symbol(""), SymbolShape::Unknown);
        assert!(classify_symbol("600519").exchange().is_some());
        assert!(classify_symbol("EURUSD").exchange().is_none());
    }
}
