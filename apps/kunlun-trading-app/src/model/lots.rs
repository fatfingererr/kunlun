//! A-share quantities in lots (手): one lot is [`SHARES_PER_LOT`] shares.
//!
//! The server, the SDK and the wire count every quantity in shares; the window shows and takes
//! A-share quantities (order, filled, open, bar volume) in lots and converts exactly, with
//! integers only:
//!
//! | Shares | Lots shown |
//! |---|---|
//! | 500 | `5` |
//! | 150 | `1.5` |
//! | 101 | `1.01` |
//! | 1 | `0.01` |
//!
//! Input takes a positive whole number of lots (`5` is 500 shares). Quantities are shown as bare
//! numbers, without a unit. Other markets keep their own units (FX: units of the base currency).

use kunlun_client::Market;

use super::input::{symbol_hint, FieldError, SymbolHint};

/// Shares in one lot.
pub const SHARES_PER_LOT: u64 = 100;

/// Whether an order of `market` and `symbol` counts in lots: A-shares, or an unknown market
/// with an A-share symbol.
pub fn is_cna(market: Option<Market>, symbol: &str) -> bool {
    match market {
        Some(m) => m == Market::CnA,
        None => matches!(symbol_hint(symbol), SymbolHint::CnA(_)),
    }
}

/// `shares` in lots: whole when a multiple of 100, else the exact decimal without trailing zeros.
pub fn format_lots(shares: u64) -> String {
    let (whole, rest) = (shares / SHARES_PER_LOT, shares % SHARES_PER_LOT);
    match rest {
        0 => whole.to_string(),
        r if r % 10 == 0 => format!("{whole}.{}", r / 10),
        r => format!("{whole}.{r:02}"),
    }
}

/// Parses a positive whole number of lots into shares.
pub fn parse_lots(s: &str) -> Result<u64, FieldError> {
    let s = s.trim();
    if s.is_empty() {
        return Err(FieldError::Required);
    }
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(FieldError::Lots);
    }
    let lots: u64 = s.parse().map_err(|_| FieldError::Lots)?;
    match lots.checked_mul(SHARES_PER_LOT) {
        Some(shares) if shares > 0 => Ok(shares),
        _ => Err(FieldError::Lots),
    }
}

/// The text of a quantity: lots for A-shares, the number of units otherwise; never a unit.
pub fn qty_text(cna: bool, shares: u64) -> String {
    if cna {
        format_lots(shares)
    } else {
        shares.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_show_as_exact_lots() {
        let table = [
            (500, "5"),
            (150, "1.5"),
            (101, "1.01"),
            (1, "0.01"),
            (10, "0.1"),
            (100, "1"),
            (0, "0"),
            (1_234_567, "12345.67"),
            (151_254, "1512.54"),
        ];
        for (shares, lots) in table {
            assert_eq!(format_lots(shares), lots, "{shares}");
        }
        assert_eq!(format_lots(u64::MAX), "184467440737095516.15");
    }

    #[test]
    fn whole_lots_parse_to_shares() {
        let ok = [("1", 100), ("5", 500), (" 7 ", 700), ("100", 10_000), ("007", 700)];
        for (text, shares) in ok {
            assert_eq!(parse_lots(text), Ok(shares), "{text}");
        }
        assert_eq!(parse_lots(""), Err(FieldError::Required));
        assert_eq!(parse_lots("  "), Err(FieldError::Required));
        for bad in [
            "0",
            "000",
            "1.5",
            "1.0",
            "0.01",
            "-1",
            "+1",
            "1e2",
            ".5",
            "5.",
            "1,5",
            "abc",
            "1 000",
            "184467440737095517",
        ] {
            assert_eq!(parse_lots(bad), Err(FieldError::Lots), "{bad}");
        }
        // A whole number of lots shows as the number typed.
        for lots in [1_u64, 5, 100, 1234] {
            assert_eq!(
                parse_lots(&format_lots(lots * SHARES_PER_LOT)),
                Ok(lots * SHARES_PER_LOT)
            );
        }
    }

    #[test]
    fn a_share_quantities_show_lots_without_a_unit() {
        assert!(is_cna(Some(Market::CnA), "600519"));
        assert!(is_cna(None, "000001"));
        assert!(!is_cna(Some(Market::Fx), "EURUSD"));
        assert!(!is_cna(None, "EURUSD"));
        assert!(!is_cna(None, "ABCDEF"));
        assert_eq!(qty_text(true, 150), "1.5");
        assert_eq!(qty_text(true, 500), "5");
        assert_eq!(qty_text(false, 100_000), "100000");
    }
}
