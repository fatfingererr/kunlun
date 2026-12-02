//! Converts FIX price fields (tags 44, 31, and 6) to and from `(mantissa, scale)` without floating-point arithmetic.
//!
//! The reporting dialect requires exactly `scale` decimal places in each price string:
//!
//! | `(mantissa, scale)` | String |
//! |---|---|
//! | `(108345, 5)` | `1.08345` |
//! | `(151234, 3)` | `151.234` |
//! | `(168800, 2)` | `1688.00` |
//!
//! The parser recovers `(mantissa, scale)` directly from the string without consulting
//! an instrument master file. The implementation is shared with [`crate::market::price`];
//! this module is the FIX entry point.

pub use crate::market::price::{format_scaled, parse_scaled, DecimalError, MAX_SCALE};

use crate::market::Price;

/// Formats a [`Price`] as a FIX price string.
pub fn format_price(p: &Price) -> String {
    format_scaled(p.mantissa, p.scale)
}

/// Parses a FIX price string into a [`Price`].
pub fn parse_price(s: &str) -> Result<Price, DecimalError> {
    let (mantissa, scale) = parse_scaled(s)?;
    Ok(Price { mantissa, scale })
}

/// Average execution price: `Σ(px × qty) / Σqty`, truncated toward zero at `scale + 4` decimal places.
///
/// `fills` contains `(price, quantity)` pairs. Prices may have different scales; the
/// calculation first aligns them to the largest scale. Returns `None` if there are no
/// fills or the total quantity is zero.
pub fn average_price(fills: &[(Price, u64)]) -> Option<Price> {
    let total_qty: u128 = fills.iter().map(|(_, q)| *q as u128).sum();
    if total_qty == 0 {
        return None;
    }
    let base_scale = fills.iter().map(|(p, _)| p.scale).max()?;
    let out_scale = base_scale.saturating_add(4).min(MAX_SCALE);
    let mut notional: i128 = 0;
    for (p, q) in fills {
        let aligned = p.rescale(base_scale)?;
        notional = notional.checked_add(i128::from(aligned.mantissa).checked_mul(*q as i128)?)?;
    }
    let factor = 10i128.checked_pow(u32::from(out_scale - base_scale))?;
    let avg = notional.checked_mul(factor)? / (total_qty as i128);
    Price::new(i64::try_from(avg).ok()?, out_scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialect_examples() {
        assert_eq!(format_scaled(108345, 5), "1.08345");
        assert_eq!(format_scaled(151234, 3), "151.234");
        assert_eq!(format_scaled(168800, 2), "1688.00");
        assert_eq!(parse_scaled("1688.00").unwrap(), (168800, 2));
        let p = parse_price("151.234").unwrap();
        assert_eq!(p, Price::new(151234, 3).unwrap());
        assert_eq!(format_price(&p), "151.234");
        assert!(parse_price("1,000").is_err());
    }

    #[test]
    fn average_price_is_exact_and_truncated() {
        let a = Price::new(108340, 5).unwrap();
        let b = Price::new(108350, 5).unwrap();
        // (1.08340 × 1 + 1.08350 × 2) / 3 = 1.083466666…, truncated to nine decimal places.
        let avg = average_price(&[(a, 1), (b, 2)]).unwrap();
        assert_eq!(avg.scale, 9);
        assert_eq!(format_price(&avg), "1.083466666");
        assert_eq!(average_price(&[]), None);
        assert_eq!(average_price(&[(a, 0)]), None);
        let mixed = average_price(&[
            (Price::new(1688, 0).unwrap(), 100),
            (Price::new(168900, 2).unwrap(), 100),
        ])
        .unwrap();
        assert!(mixed.eq_value(&Price::new(16885, 1).unwrap()));
    }
}
