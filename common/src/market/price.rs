//! Decimal price as `mantissa × 10^-scale`, using integer arithmetic throughout.
//!
//! Converting a price among wire fields, FIX strings, and accounting calculations with
//! floating-point arithmetic can produce inconsistent rounding for certain digits.
//! Representing it as `(mantissa, scale)` makes every conversion exactly reversible.
//!
//! | Price | Mantissa | Scale | FIX string |
//! |---|---|---|---|
//! | 1.08345 | 108345 | 5 | `1.08345` |
//! | 151.234 | 151234 | 3 | `151.234` |
//! | 1688.00 | 168800 | 2 | `1688.00` |
//!
//! A FIX string has exactly `scale` decimal places, so `1688.00` and `1688` parse to
//! different `(mantissa, scale)` pairs. Use [`Price::cmp_value`] and [`Price::eq_value`]
//! to compare their numeric values.

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Maximum permitted decimal scale; `10^18` still fits in `i64`.
pub const MAX_SCALE: u8 = 18;

/// Decimal string parse error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecimalError {
    /// Empty string.
    #[error("price string is empty")]
    Empty,
    /// Contains characters other than digits, a sign, or one decimal point.
    #[error("price string has invalid character {0:?}")]
    InvalidChar(char),
    /// Invalid decimal point position (leading, trailing, or repeated).
    #[error("misplaced decimal point in price string")]
    MisplacedPoint,
    /// Decimal scale exceeds [`MAX_SCALE`].
    #[error("{0} decimal places exceed limit {MAX_SCALE}")]
    ScaleTooLarge(usize),
    /// Value exceeds the `i64` range.
    #[error("price value out of range")]
    Overflow,
}

/// Formats `(mantissa, scale)` as a decimal string with exactly `scale` places.
///
/// ```
/// use kunlun_common::market::price::format_scaled;
///
/// assert_eq!(format_scaled(108345, 5), "1.08345");
/// assert_eq!(format_scaled(168800, 2), "1688.00");
/// assert_eq!(format_scaled(-5, 2), "-0.05");
/// assert_eq!(format_scaled(42, 0), "42");
/// ```
pub fn format_scaled(mantissa: i64, scale: u8) -> String {
    let negative = mantissa < 0;
    let abs = (mantissa as i128).unsigned_abs();
    let digits = abs.to_string();
    let scale = scale as usize;
    let mut out = String::with_capacity(digits.len() + scale + 3);
    if negative {
        out.push('-');
    }
    if scale == 0 {
        out.push_str(&digits);
        return out;
    }
    if digits.len() > scale {
        let (int_part, frac_part) = digits.split_at(digits.len() - scale);
        out.push_str(int_part);
        out.push('.');
        out.push_str(frac_part);
    } else {
        out.push_str("0.");
        for _ in 0..scale - digits.len() {
            out.push('0');
        }
        out.push_str(&digits);
    }
    out
}

/// Parses a decimal string into `(mantissa, scale)`; `scale` equals its decimal places.
///
/// Accepts an optional sign, an integer part, and an optional fractional part.
/// Rejects exponent notation, whitespace, and leading or trailing decimal points.
///
/// ```
/// use kunlun_common::market::price::parse_scaled;
///
/// assert_eq!(parse_scaled("1.08345").unwrap(), (108345, 5));
/// assert_eq!(parse_scaled("1688.00").unwrap(), (168800, 2));
/// assert_eq!(parse_scaled("-0.05").unwrap(), (-5, 2));
/// assert_eq!(parse_scaled("42").unwrap(), (42, 0));
/// assert!(parse_scaled("1e5").is_err());
/// ```
pub fn parse_scaled(s: &str) -> Result<(i64, u8), DecimalError> {
    if s.is_empty() {
        return Err(DecimalError::Empty);
    }
    let bytes = s.as_bytes();
    let (negative, body) = match bytes[0] {
        b'-' => (true, &bytes[1..]),
        b'+' => (false, &bytes[1..]),
        _ => (false, bytes),
    };
    if body.is_empty() {
        return Err(DecimalError::Empty);
    }
    let mut mantissa: i128 = 0;
    let mut scale: usize = 0;
    let mut seen_point = false;
    let mut int_digits = 0usize;
    for (i, &b) in body.iter().enumerate() {
        match b {
            b'0'..=b'9' => {
                mantissa = mantissa * 10 + i128::from(b - b'0');
                if mantissa > i128::from(i64::MAX) + 1 {
                    return Err(DecimalError::Overflow);
                }
                if seen_point {
                    scale += 1;
                } else {
                    int_digits += 1;
                }
            }
            b'.' => {
                if seen_point || i == 0 || i == body.len() - 1 {
                    return Err(DecimalError::MisplacedPoint);
                }
                seen_point = true;
            }
            other => {
                return Err(DecimalError::InvalidChar(other as char));
            }
        }
    }
    if int_digits == 0 {
        return Err(DecimalError::MisplacedPoint);
    }
    if scale > MAX_SCALE as usize {
        return Err(DecimalError::ScaleTooLarge(scale));
    }
    let signed = if negative { -mantissa } else { mantissa };
    let value = i64::try_from(signed).map_err(|_| DecimalError::Overflow)?;
    Ok((value, scale as u8))
}

/// Decimal price.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct Price {
    /// Mantissa.
    pub mantissa: i64,
    /// Decimal scale (0 ..= [`MAX_SCALE`]).
    pub scale: u8,
}

impl Price {
    /// Zero with scale zero.
    pub const ZERO: Price = Price { mantissa: 0, scale: 0 };

    /// Constructs a price, returning `None` if `scale` exceeds [`MAX_SCALE`].
    pub const fn new(mantissa: i64, scale: u8) -> Option<Self> {
        if scale > MAX_SCALE {
            None
        } else {
            Some(Self { mantissa, scale })
        }
    }

    /// Whether the value is positive.
    pub const fn is_positive(&self) -> bool {
        self.mantissa > 0
    }

    /// Whether the value is zero.
    pub const fn is_zero(&self) -> bool {
        self.mantissa == 0
    }

    /// Converts exactly to another scale, returning `None` on precision loss or overflow.
    ///
    /// ```
    /// use kunlun_common::market::Price;
    ///
    /// let p = Price::new(1688, 0).unwrap();
    /// assert_eq!(p.rescale(2), Some(Price::new(168800, 2).unwrap()));
    /// assert_eq!(Price::new(168801, 2).unwrap().rescale(1), None);
    /// ```
    pub fn rescale(&self, scale: u8) -> Option<Price> {
        if scale > MAX_SCALE {
            return None;
        }
        match scale.cmp(&self.scale) {
            Ordering::Equal => Some(*self),
            Ordering::Greater => {
                let factor = 10i64.checked_pow(u32::from(scale - self.scale))?;
                Some(Price {
                    mantissa: self.mantissa.checked_mul(factor)?,
                    scale,
                })
            }
            Ordering::Less => {
                let factor = 10i64.checked_pow(u32::from(self.scale - scale))?;
                if self.mantissa % factor != 0 {
                    return None;
                }
                Some(Price {
                    mantissa: self.mantissa / factor,
                    scale,
                })
            }
        }
    }

    /// Removes trailing zeros to produce the shortest equivalent representation.
    pub fn normalized(&self) -> Price {
        let mut p = *self;
        while p.scale > 0 && p.mantissa % 10 == 0 {
            p.mantissa /= 10;
            p.scale -= 1;
        }
        p
    }

    /// Compares numeric values even when their scales differ.
    pub fn cmp_value(&self, other: &Price) -> Ordering {
        let scale = self.scale.max(other.scale);
        let a = i128::from(self.mantissa) * 10i128.pow(u32::from(scale - self.scale));
        let b = i128::from(other.mantissa) * 10i128.pow(u32::from(scale - other.scale));
        a.cmp(&b)
    }

    /// Tests numeric equality (`1688` equals `1688.00`).
    pub fn eq_value(&self, other: &Price) -> bool {
        self.cmp_value(other) == Ordering::Equal
    }

    /// Returns price times quantity as an `i128` notional `(mantissa, scale)` pair;
    /// returns `None` on overflow.
    pub fn notional(&self, qty: u64) -> Option<i128> {
        i128::from(self.mantissa).checked_mul(i128::from(qty))
    }

    /// Whether the price is an integer multiple of `tick`, the minimum price increment
    /// represented as a mantissa at the same scale.
    pub fn is_multiple_of_tick(&self, tick: Price) -> bool {
        if tick.mantissa <= 0 {
            return true;
        }
        let scale = self.scale.max(tick.scale);
        let (Some(p), Some(t)) = (self.rescale(scale), tick.rescale(scale)) else {
            return false;
        };
        p.mantissa % t.mantissa == 0
    }
}

impl fmt::Display for Price {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&format_scaled(self.mantissa, self.scale))
    }
}

impl FromStr for Price {
    type Err = DecimalError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (mantissa, scale) = parse_scaled(s)?;
        Ok(Price { mantissa, scale })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_examples() {
        assert_eq!(format_scaled(108345, 5), "1.08345");
        assert_eq!(format_scaled(151234, 3), "151.234");
        assert_eq!(format_scaled(168800, 2), "1688.00");
        assert_eq!(format_scaled(5, 3), "0.005");
        assert_eq!(format_scaled(0, 2), "0.00");
        assert_eq!(format_scaled(-108345, 5), "-1.08345");
        assert_eq!(format_scaled(i64::MIN, 0), i64::MIN.to_string());
        assert_eq!(format_scaled(i64::MAX, 18), "9.223372036854775807");
    }

    #[test]
    fn parse_examples() {
        assert_eq!(parse_scaled("1.08345"), Ok((108345, 5)));
        assert_eq!(parse_scaled("151.234"), Ok((151234, 3)));
        assert_eq!(parse_scaled("0.005"), Ok((5, 3)));
        assert_eq!(parse_scaled("+7"), Ok((7, 0)));
        assert_eq!(parse_scaled("-9223372036854775808"), Ok((i64::MIN, 0)));
    }

    #[test]
    fn parse_rejects_malformed() {
        assert_eq!(parse_scaled(""), Err(DecimalError::Empty));
        assert_eq!(parse_scaled("-"), Err(DecimalError::Empty));
        assert_eq!(parse_scaled(".5"), Err(DecimalError::MisplacedPoint));
        assert_eq!(parse_scaled("5."), Err(DecimalError::MisplacedPoint));
        assert_eq!(parse_scaled("1.2.3"), Err(DecimalError::MisplacedPoint));
        assert_eq!(parse_scaled("1e5"), Err(DecimalError::InvalidChar('e')));
        assert_eq!(parse_scaled(" 1"), Err(DecimalError::InvalidChar(' ')));
        assert_eq!(
            parse_scaled("0.1234567890123456789"),
            Err(DecimalError::ScaleTooLarge(19))
        );
        assert_eq!(parse_scaled("9223372036854775808"), Err(DecimalError::Overflow));
        assert_eq!(parse_scaled("99999999999999999999999"), Err(DecimalError::Overflow));
    }

    #[test]
    fn format_parse_round_trip() {
        for &(m, s) in &[(108345i64, 5u8), (0, 0), (1, 18), (-42, 1), (168800, 2), (i64::MAX, 3)] {
            let text = format_scaled(m, s);
            assert_eq!(parse_scaled(&text), Ok((m, s)), "{text}");
        }
    }

    #[test]
    fn price_value_comparisons() {
        let a: Price = "1688".parse().unwrap();
        let b: Price = "1688.00".parse().unwrap();
        assert_ne!(a, b);
        assert!(a.eq_value(&b));
        assert_eq!(b.normalized(), a);
        let c: Price = "1688.01".parse().unwrap();
        assert_eq!(a.cmp_value(&c), Ordering::Less);
        assert_eq!(c.to_string(), "1688.01");
    }

    #[test]
    fn price_rescale_and_tick() {
        let p = Price::new(108345, 5).unwrap();
        assert_eq!(
            p.rescale(6),
            Some(Price {
                mantissa: 1083450,
                scale: 6
            })
        );
        assert_eq!(p.rescale(4), None);
        assert!(Price::new(0, 19).is_none());
        let tick = Price::new(1, 2).unwrap();
        assert!(Price::new(168800, 2).unwrap().is_multiple_of_tick(tick));
        assert!(!Price::new(16880, 3)
            .unwrap()
            .is_multiple_of_tick(Price::new(5, 2).unwrap()));
        assert_eq!(Price::new(150, 2).unwrap().notional(100), Some(15000));
    }

    proptest::proptest! {
        #[test]
        fn prop_round_trip(m in proptest::num::i64::ANY, s in 0u8..=MAX_SCALE) {
            let text = format_scaled(m, s);
            proptest::prop_assert_eq!(parse_scaled(&text), Ok((m, s)));
        }
    }
}
