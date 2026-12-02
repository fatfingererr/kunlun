//! Position value types: fixed-point money, rates, charges, currencies, mark prices, and the keys
//! of the five PnL levels.
//!
//! # Money
//!
//! [`Amount`] is an `i128` count of `10^-AMOUNT_SCALE` currency units. Prices in kunlun have at
//! most five decimal places, so a notional `price × quantity` ([`Amount::of`]) and every sum of
//! notionals is exact. A rate applied to a notional ([`Amount::mul_ratio_ceil_to`]) is computed
//! from the exact rational product and rounded once, straight to the currency's minor unit.
//!
//! | Operation | Rounding |
//! |---|---|
//! | [`Amount::of`], `+`, `-`, [`Amount::checked_mul_qty`] | exact |
//! | [`Amount::ceil_to`], [`Amount::mul_ratio_ceil_to`] | up (toward +∞) to a multiple of the minor unit |
//! | [`Amount::floor_to`], [`alloc_floor`], [`Charges::share_floor`] | down (toward −∞) to a multiple of the minor unit |
//! | [`Amount::mul_ratio`] | half to even at `AMOUNT_SCALE` places, only when the exact product has more |
//! | [`Amount::per_qty_trunc`] | toward zero (average prices for display) |
//!
//! `+`, `-`, and unary `-` saturate at the `i128` bounds instead of wrapping. The range
//! (about `1.7 × 10^28` currency units) is far beyond any position the engine accepts, so
//! saturation is a guard, not a rounding mode.
//!
//! # Text form
//!
//! JSON and admin output carry amounts as decimal strings: [`Amount`]'s `Display` (and its serde
//! form) prints the shortest exact representation (`"54.5"`, `"-8000"`), and
//! [`Amount::format_dp`] pads to a fixed number of places (`"54.50"`). Parsing accepts an
//! optional sign, digits, and up to `AMOUNT_SCALE` significant decimal places.

use std::collections::BTreeMap;
use std::fmt;
use std::iter::Sum;
use std::ops::{Add, AddAssign, Neg, Sub, SubAssign};
use std::str::FromStr;
use std::sync::Arc;

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::account_id::{FullAccount, FUND_LEN};
use crate::market::{
    classify_symbol, format_scaled, parse_scaled, DecimalError, Market, Price, SymbolShape, MAX_SCALE,
};

/// Decimal places of [`Amount`].
pub const AMOUNT_SCALE: u8 = 10;

/// Raw value of one currency unit (`10^AMOUNT_SCALE`).
const ONE_UNIT: i128 = 10_000_000_000;

/// Signed quantity: positive for a long position or a buy, negative for a short position.
pub type Qty = i64;

/// `10^exp`, `None` past `10^38`.
fn pow10(exp: u32) -> Option<i128> {
    10i128.checked_pow(exp)
}

/// Raw value of one minor unit of a currency with `dp` decimal places; `dp` above
/// [`AMOUNT_SCALE`] counts as [`AMOUNT_SCALE`].
fn unit_raw(dp: u8) -> i128 {
    let exp = AMOUNT_SCALE.saturating_sub(dp.min(AMOUNT_SCALE));
    pow10(u32::from(exp)).unwrap_or(1)
}

/// Floor of `a / b` for `b > 0`.
fn div_floor(a: i128, b: i128) -> i128 {
    a.div_euclid(b)
}

/// Ceiling of `a / b` for `b > 0`.
fn div_ceil(a: i128, b: i128) -> i128 {
    let q = a.div_euclid(b);
    if a.rem_euclid(b) == 0 {
        q
    } else {
        q.saturating_add(1)
    }
}

/// `floor(a × num / den)` for `den > 0` and `num ≥ 0`, without forming `a × num`.
///
/// `a = q·den + r` with `0 ≤ r < den`, so the result is `q·num + floor(r·num / den)`; when
/// `num ≤ den` neither product can exceed `|a|` or `den²`.
fn mul_div_floor(a: i128, num: i128, den: i128) -> Option<i128> {
    if den <= 0 || num < 0 {
        return None;
    }
    let q = a.div_euclid(den);
    let r = a.rem_euclid(den);
    q.checked_mul(num)?.checked_add(div_floor(r.checked_mul(num)?, den))
}

/// `ceil(a × num / den)` for `den > 0` and `num ≥ 0`; same decomposition as [`mul_div_floor`].
fn mul_div_ceil(a: i128, num: i128, den: i128) -> Option<i128> {
    if den <= 0 || num < 0 {
        return None;
    }
    let q = a.div_euclid(den);
    let r = a.rem_euclid(den);
    q.checked_mul(num)?.checked_add(div_ceil(r.checked_mul(num)?, den))
}

// ========== Amount ==========

/// Money: a fixed-point integer with [`AMOUNT_SCALE`] decimal places, in the currency of the
/// position it belongs to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Amount(pub i128);

impl Amount {
    /// Zero.
    pub const ZERO: Amount = Amount(0);
    /// Largest representable amount.
    pub const MAX: Amount = Amount(i128::MAX);
    /// Smallest representable amount.
    pub const MIN: Amount = Amount(i128::MIN);

    /// Whole currency units.
    pub fn from_units(units: i64) -> Amount {
        // |i64| × 10^10 < 10^29 fits in i128.
        Amount(i128::from(units) * ONE_UNIT)
    }

    /// `mantissa × 10^-scale`; `None` when `scale` exceeds [`AMOUNT_SCALE`] or the value overflows.
    pub fn from_scaled(mantissa: i128, scale: u8) -> Option<Amount> {
        if scale > AMOUNT_SCALE {
            return None;
        }
        mantissa
            .checked_mul(pow10(u32::from(AMOUNT_SCALE - scale))?)
            .map(Amount)
    }

    /// One minor unit of a currency with `dp` decimal places (`0.01` for `dp = 2`).
    pub fn unit(dp: u8) -> Amount {
        Amount(unit_raw(dp))
    }

    /// Exact notional `px × qty`; `None` when the price has more than [`AMOUNT_SCALE`] decimal
    /// places or the product overflows.
    ///
    /// ```
    /// use kunlun_common::market::Price;
    /// use kunlun_common::position::Amount;
    ///
    /// let px: Price = "1.08345".parse().unwrap();
    /// assert_eq!(Amount::of(&px, 100_000).unwrap().to_string(), "108345");
    /// ```
    pub fn of(px: &Price, qty: Qty) -> Option<Amount> {
        Amount::from_scaled(i128::from(px.mantissa), px.scale)?.checked_mul_qty(qty)
    }

    /// Value of one unit at `px`: exact for prices with at most [`AMOUNT_SCALE`] decimal places,
    /// truncated toward zero beyond that.
    ///
    /// Multiplying this per-unit value by quantities ([`Amount::saturating_mul_qty`]) is linear in
    /// the quantity, so mark-to-market values of many accounts add up exactly.
    pub fn per_unit(px: &Price) -> Amount {
        let m = i128::from(px.mantissa);
        if px.scale <= AMOUNT_SCALE {
            Amount(m * unit_raw(px.scale))
        } else {
            Amount(pow10(u32::from(px.scale - AMOUNT_SCALE)).map_or(0, |d| m / d))
        }
    }

    /// `self × qty`; `None` on overflow.
    pub fn checked_mul_qty(self, qty: Qty) -> Option<Amount> {
        self.0.checked_mul(i128::from(qty)).map(Amount)
    }

    /// `self × qty`, saturating at the bounds.
    pub fn saturating_mul_qty(self, qty: Qty) -> Amount {
        Amount(self.0.saturating_mul(i128::from(qty)))
    }

    /// `self + other`; `None` on overflow.
    pub fn checked_add(self, other: Amount) -> Option<Amount> {
        self.0.checked_add(other.0).map(Amount)
    }

    /// `self - other`; `None` on overflow.
    pub fn checked_sub(self, other: Amount) -> Option<Amount> {
        self.0.checked_sub(other.0).map(Amount)
    }

    /// Absolute value (saturating).
    pub fn abs(self) -> Amount {
        Amount(self.0.saturating_abs())
    }

    /// Whether the amount is zero.
    pub const fn is_zero(self) -> bool {
        self.0 == 0
    }

    /// Whether the amount is below zero.
    pub const fn is_negative(self) -> bool {
        self.0 < 0
    }

    /// Whether the amount is above zero.
    pub const fn is_positive(self) -> bool {
        self.0 > 0
    }

    /// `floor(self × num / den)` at [`AMOUNT_SCALE`] places; `None` when `den ≤ 0`, `num < 0`, or
    /// the result overflows (never for `num ≤ den`).
    pub fn mul_div_floor(self, num: Qty, den: Qty) -> Option<Amount> {
        mul_div_floor(self.0, i128::from(num), i128::from(den)).map(Amount)
    }

    /// `self × r`, rounded half to even at [`AMOUNT_SCALE`] places when the exact product has more
    /// decimal places; `None` on overflow.
    pub fn mul_ratio(self, r: &Ratio) -> Option<Amount> {
        let c = pow10(u32::from(r.scale))?;
        let m = i128::from(r.mantissa);
        let q = self.0.div_euclid(c);
        let x = self.0.rem_euclid(c).checked_mul(m)?;
        let frac = x.rem_euclid(c);
        let mut out = q.checked_mul(m)?.checked_add(x.div_euclid(c))?;
        let twice = frac.checked_mul(2)?;
        if twice > c || (twice == c && out % 2 != 0) {
            out = out.checked_add(1)?;
        }
        Some(Amount(out))
    }

    /// `self × r` rounded up to a whole multiple of the minor unit with `dp` decimal places,
    /// computed from the exact product (no intermediate rounding); `None` on overflow.
    ///
    /// ```
    /// use kunlun_common::position::{ Amount, Ratio };
    ///
    /// let rate: Ratio = "0.001".parse().unwrap();
    /// let notional: Amount = "1005.00".parse().unwrap();
    /// assert_eq!(notional.mul_ratio_ceil_to(&rate, 2).unwrap().to_string(), "1.01");
    /// ```
    pub fn mul_ratio_ceil_to(self, r: &Ratio, dp: u8) -> Option<Amount> {
        let unit = unit_raw(dp);
        let den = pow10(u32::from(r.scale))?.checked_mul(unit)?;
        mul_div_ceil(self.0, i128::from(r.mantissa), den)?
            .checked_mul(unit)
            .map(Amount)
    }

    /// Round up (toward +∞) to a multiple of the minor unit with `dp` decimal places.
    pub fn ceil_to(self, dp: u8) -> Amount {
        let unit = unit_raw(dp);
        Amount(div_ceil(self.0, unit).saturating_mul(unit))
    }

    /// Round down (toward −∞) to a multiple of the minor unit with `dp` decimal places.
    pub fn floor_to(self, dp: u8) -> Amount {
        let unit = unit_raw(dp);
        Amount(div_floor(self.0, unit).saturating_mul(unit))
    }

    /// Whether the amount is a whole multiple of the minor unit with `dp` decimal places.
    pub fn is_multiple_of_unit(self, dp: u8) -> bool {
        self.0.rem_euclid(unit_raw(dp)) == 0
    }

    /// `self ÷ qty` truncated toward zero to `scale` decimal places, as a [`Price`]; `None` when
    /// `qty` is zero, `scale` exceeds [`MAX_SCALE`], or the mantissa does not fit `i64`.
    ///
    /// Used for average prices: `cost ÷ quantity` at `price_scale + 4` places.
    pub fn per_qty_trunc(self, qty: Qty, scale: u8) -> Option<Price> {
        if qty == 0 || scale > MAX_SCALE {
            return None;
        }
        let mantissa = if scale <= AMOUNT_SCALE {
            let den = i128::from(qty).checked_mul(pow10(u32::from(AMOUNT_SCALE - scale))?)?;
            self.0.checked_div(den)?
        } else {
            self.0
                .checked_mul(pow10(u32::from(scale - AMOUNT_SCALE))?)?
                .checked_div(i128::from(qty))?
        };
        Price::new(i64::try_from(mantissa).ok()?, scale)
    }

    /// Decimal string with at least `min_dp` decimal places, more when the value needs them; the
    /// value is never rounded.
    ///
    /// ```
    /// use kunlun_common::position::Amount;
    ///
    /// let fee: Amount = "54.5".parse().unwrap();
    /// assert_eq!(fee.format_dp(2), "54.50");
    /// assert_eq!(fee.format_dp(0), "54.5");
    /// assert_eq!(Amount::from_units(-8000).format_dp(0), "-8000");
    /// ```
    pub fn format_dp(self, min_dp: u8) -> String {
        let abs = self.0.unsigned_abs();
        let unit = ONE_UNIT.unsigned_abs();
        let int = abs / unit;
        let mut frac = format!("{:010}", abs % unit);
        let keep = usize::from(min_dp.min(AMOUNT_SCALE));
        while frac.len() > keep && frac.ends_with('0') {
            frac.pop();
        }
        let mut out = String::with_capacity(48);
        if self.0 < 0 {
            out.push('-');
        }
        out.push_str(&int.to_string());
        if !frac.is_empty() {
            out.push('.');
            out.push_str(&frac);
        }
        out
    }
}

impl fmt::Display for Amount {
    /// Shortest exact decimal form.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_dp(0))
    }
}

/// Amount string parse error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AmountParseError {
    /// Empty string or a lone sign.
    #[error("amount string is empty")]
    Empty,
    /// A character other than digits, a leading sign, or one decimal point.
    #[error("amount string has invalid character {0:?}")]
    InvalidChar(char),
    /// Leading, trailing, or repeated decimal point.
    #[error("misplaced decimal point in amount string")]
    MisplacedPoint,
    /// A non-zero digit beyond the last representable decimal place.
    #[error("amount has more than {AMOUNT_SCALE} significant decimal places")]
    TooPrecise,
    /// Value outside the representable range.
    #[error("amount out of range")]
    Overflow,
}

impl FromStr for Amount {
    type Err = AmountParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bytes = s.as_bytes();
        let (negative, body) = match bytes.first() {
            None => {
                return Err(AmountParseError::Empty);
            }
            Some(b'-') => (true, &bytes[1..]),
            Some(b'+') => (false, &bytes[1..]),
            Some(_) => (false, bytes),
        };
        if body.is_empty() {
            return Err(AmountParseError::Empty);
        }
        let (int_part, frac_part) = match body.iter().position(|&b| b == b'.') {
            Some(i) => (&body[..i], Some(&body[i + 1..])),
            None => (body, None),
        };
        if int_part.is_empty() || frac_part.is_some_and(<[u8]>::is_empty) {
            return Err(AmountParseError::MisplacedPoint);
        }
        let digit = |b: u8| -> Result<i128, AmountParseError> {
            match b {
                b'0'..=b'9' => Ok(i128::from(b - b'0')),
                b'.' => Err(AmountParseError::MisplacedPoint),
                other => Err(AmountParseError::InvalidChar(other as char)),
            }
        };
        let mut raw: i128 = 0;
        for &b in int_part {
            let d = digit(b)?;
            raw = raw
                .checked_mul(10)
                .and_then(|v| v.checked_add(d))
                .ok_or(AmountParseError::Overflow)?;
        }
        raw = raw.checked_mul(ONE_UNIT).ok_or(AmountParseError::Overflow)?;
        if let Some(frac) = frac_part {
            let mut place = ONE_UNIT;
            for &b in frac {
                let d = digit(b)?;
                place /= 10;
                if place == 0 {
                    if d != 0 {
                        return Err(AmountParseError::TooPrecise);
                    }
                } else {
                    raw = raw.checked_add(d * place).ok_or(AmountParseError::Overflow)?;
                }
            }
        }
        Ok(Amount(if negative { -raw } else { raw }))
    }
}

impl Serialize for Amount {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Amount {
    /// Accepts a decimal string or a JSON integer (whole currency units).
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct AmountVisitor;

        impl Visitor<'_> for AmountVisitor {
            type Value = Amount;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a decimal amount string")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Amount, E> {
                v.parse().map_err(E::custom)
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Amount, E> {
                Ok(Amount::from_units(v))
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Amount, E> {
                i64::try_from(v)
                    .map(Amount::from_units)
                    .map_err(|_| E::custom(AmountParseError::Overflow))
            }
        }

        deserializer.deserialize_any(AmountVisitor)
    }
}

impl Add for Amount {
    type Output = Amount;

    fn add(self, rhs: Amount) -> Amount {
        Amount(self.0.saturating_add(rhs.0))
    }
}

impl Sub for Amount {
    type Output = Amount;

    fn sub(self, rhs: Amount) -> Amount {
        Amount(self.0.saturating_sub(rhs.0))
    }
}

impl Neg for Amount {
    type Output = Amount;

    fn neg(self) -> Amount {
        Amount(self.0.saturating_neg())
    }
}

impl AddAssign for Amount {
    fn add_assign(&mut self, rhs: Amount) {
        *self = *self + rhs;
    }
}

impl SubAssign for Amount {
    fn sub_assign(&mut self, rhs: Amount) {
        *self = *self - rhs;
    }
}

impl Sum for Amount {
    fn sum<I: Iterator<Item = Amount>>(iter: I) -> Amount {
        iter.fold(Amount::ZERO, Add::add)
    }
}

impl<'a> Sum<&'a Amount> for Amount {
    fn sum<I: Iterator<Item = &'a Amount>>(iter: I) -> Amount {
        iter.copied().sum()
    }
}

/// Split `total` across `weights` in proportion: every part but the last is
/// `floor(total × wᵢ / Σw)` rounded down to the minor unit with `dp` decimal places, and the last
/// part takes the remainder, so the parts always add up to `total` exactly.
///
/// Weights count by absolute value. With no weights the result is empty; when every weight is
/// zero the last part takes everything. For a non-negative `total` every part is non-negative.
///
/// ```
/// use kunlun_common::position::{ alloc_floor, Amount };
///
/// let fee: Amount = "0.21".parse().unwrap();
/// let parts = alloc_floor(fee, &[1, 1], 2);
/// assert_eq!(parts, vec!["0.10".parse().unwrap(), "0.11".parse::<Amount>().unwrap()]);
/// ```
pub fn alloc_floor(total: Amount, weights: &[Qty], dp: u8) -> Vec<Amount> {
    let Some((_, head)) = weights.split_last() else {
        return Vec::new();
    };
    let sum: i128 = weights.iter().map(|w| i128::from(w.unsigned_abs())).sum();
    let mut out = Vec::with_capacity(weights.len());
    let mut given = Amount::ZERO;
    for w in head {
        let share = if sum == 0 {
            Amount::ZERO
        } else {
            mul_div_floor(total.0, i128::from(w.unsigned_abs()), sum)
                .map_or(Amount::ZERO, |raw| Amount(raw).floor_to(dp))
        };
        given += share;
        out.push(share);
    }
    out.push(total - given);
    out
}

// ========== Ratio ==========

/// Non-negative decimal rate such as a fee rate, at most [`AMOUNT_SCALE`] decimal places.
///
/// Equality compares the representation: `0.1` and `0.10` are different values of this type.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Ratio {
    mantissa: i64,
    scale: u8,
}

/// Rate parse or construction error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RatioError {
    /// Not a plain decimal number.
    #[error("invalid rate: {0}")]
    Parse(#[from] DecimalError),
    /// Below zero.
    #[error("rate must not be negative")]
    Negative,
    /// More decimal places than [`AMOUNT_SCALE`].
    #[error("rate has {0} decimal places; at most {AMOUNT_SCALE} are allowed")]
    TooPrecise(u8),
}

impl Ratio {
    /// Zero.
    pub const ZERO: Ratio = Ratio { mantissa: 0, scale: 0 };
    /// One.
    pub const ONE: Ratio = Ratio { mantissa: 1, scale: 0 };

    /// `mantissa × 10^-scale`.
    pub const fn new(mantissa: i64, scale: u8) -> Result<Ratio, RatioError> {
        if mantissa < 0 {
            return Err(RatioError::Negative);
        }
        if scale > AMOUNT_SCALE {
            return Err(RatioError::TooPrecise(scale));
        }
        Ok(Ratio { mantissa, scale })
    }

    /// Mantissa.
    pub const fn mantissa(&self) -> i64 {
        self.mantissa
    }

    /// Decimal places.
    pub const fn scale(&self) -> u8 {
        self.scale
    }

    /// Whether the rate is zero.
    pub const fn is_zero(&self) -> bool {
        self.mantissa == 0
    }

    /// Whether the rate is greater than one.
    pub fn exceeds_one(&self) -> bool {
        i128::from(self.mantissa) > pow10(u32::from(self.scale)).unwrap_or(i128::MAX)
    }
}

impl fmt::Display for Ratio {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&format_scaled(self.mantissa, self.scale))
    }
}

impl FromStr for Ratio {
    type Err = RatioError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (mantissa, scale) = parse_scaled(s.trim())?;
        Ratio::new(mantissa, scale)
    }
}

impl Serialize for Ratio {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Ratio {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(de::Error::custom)
    }
}

// ========== Charges ==========

/// Charges of one fill: fee and tax, booked separately everywhere and combined only where cost
/// and realized PnL need the total.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Charges {
    /// Fee (commission).
    pub fee: Amount,
    /// Tax.
    pub tax: Amount,
}

impl Charges {
    /// No charges.
    pub const ZERO: Charges = Charges {
        fee: Amount::ZERO,
        tax: Amount::ZERO,
    };

    /// Fee and tax.
    pub const fn new(fee: Amount, tax: Amount) -> Charges {
        Charges { fee, tax }
    }

    /// `fee + tax`.
    pub fn total(&self) -> Amount {
        self.fee + self.tax
    }

    /// Whether both components are zero.
    pub const fn is_zero(&self) -> bool {
        self.fee.is_zero() && self.tax.is_zero()
    }

    /// Whether both components are non-negative multiples of the minor unit with `dp` places.
    pub fn is_valid_for(&self, dp: u8) -> bool {
        !self.fee.is_negative()
            && !self.tax.is_negative()
            && self.fee.is_multiple_of_unit(dp)
            && self.tax.is_multiple_of_unit(dp)
    }

    /// The share of `part` out of `whole`: each component `floor(x × part / whole)` rounded down
    /// to the minor unit. `part ≥ whole` returns the charges unchanged; `part ≤ 0` or `whole ≤ 0`
    /// returns zero.
    pub fn share_floor(&self, part: Qty, whole: Qty, dp: u8) -> Charges {
        if part <= 0 || whole <= 0 {
            return Charges::ZERO;
        }
        if part >= whole {
            return *self;
        }
        let share = |x: Amount| x.mul_div_floor(part, whole).map_or(Amount::ZERO, |v| v.floor_to(dp));
        Charges {
            fee: share(self.fee),
            tax: share(self.tax),
        }
    }

    /// [`alloc_floor`] applied to each component separately.
    pub fn alloc_floor(&self, weights: &[Qty], dp: u8) -> Vec<Charges> {
        alloc_floor(self.fee, weights, dp)
            .into_iter()
            .zip(alloc_floor(self.tax, weights, dp))
            .map(|(fee, tax)| Charges { fee, tax })
            .collect()
    }
}

impl Add for Charges {
    type Output = Charges;

    fn add(self, rhs: Charges) -> Charges {
        Charges {
            fee: self.fee + rhs.fee,
            tax: self.tax + rhs.tax,
        }
    }
}

impl Sub for Charges {
    type Output = Charges;

    fn sub(self, rhs: Charges) -> Charges {
        Charges {
            fee: self.fee - rhs.fee,
            tax: self.tax - rhs.tax,
        }
    }
}

impl AddAssign for Charges {
    fn add_assign(&mut self, rhs: Charges) {
        *self = *self + rhs;
    }
}

impl SubAssign for Charges {
    fn sub_assign(&mut self, rhs: Charges) {
        *self = *self - rhs;
    }
}

impl Sum for Charges {
    fn sum<I: Iterator<Item = Charges>>(iter: I) -> Charges {
        iter.fold(Charges::ZERO, Add::add)
    }
}

/// Where the charges of a fill came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum ChargeSource {
    /// Computed from the per-market rules in the configuration.
    #[default]
    Config = 0,
    /// Taken from the charge fields of the execution report.
    Report = 1,
}

impl ChargeSource {
    /// Wire value.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Decode a wire value.
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(ChargeSource::Config),
            1 => Some(ChargeSource::Report),
            _ => None,
        }
    }

    /// Text form: `config`, `report`.
    pub const fn as_str(self) -> &'static str {
        match self {
            ChargeSource::Config => "config",
            ChargeSource::Report => "report",
        }
    }
}

// ========== Currency ==========

/// ISO 4217 currency code.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ccy(pub [u8; 3]);

/// Currency code or minor-unit error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CcyError {
    /// Not three uppercase ASCII letters.
    #[error("currency code must be three uppercase ASCII letters, got {0:?}")]
    Format(String),
    /// More minor-unit decimal places than an [`Amount`] holds.
    #[error("{ccy} minor unit of {dp} decimal places exceeds the limit of {AMOUNT_SCALE}")]
    TooManyDecimals {
        /// Currency.
        ccy: Ccy,
        /// Requested decimal places.
        dp: u8,
    },
}

impl Ccy {
    /// Chinese yuan.
    pub const CNY: Ccy = Ccy(*b"CNY");
    /// US dollar.
    pub const USD: Ccy = Ccy(*b"USD");
    /// Japanese yen.
    pub const JPY: Ccy = Ccy(*b"JPY");

    /// Parse a three-letter uppercase code.
    pub fn new(code: &str) -> Result<Ccy, CcyError> {
        let b = code.as_bytes();
        if b.len() != 3 || !b.iter().all(u8::is_ascii_uppercase) {
            return Err(CcyError::Format(code.to_string()));
        }
        Ok(Ccy([b[0], b[1], b[2]]))
    }

    /// Code as a string.
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).unwrap_or("???")
    }

    /// Default currency of a symbol: CNY for A-shares, the quote currency for an FX pair; `None`
    /// when the symbol shape does not name a currency.
    ///
    /// ```
    /// use kunlun_common::market::Market;
    /// use kunlun_common::position::Ccy;
    ///
    /// assert_eq!(Ccy::for_symbol(Market::CnA, "600519"), Some(Ccy::CNY));
    /// assert_eq!(Ccy::for_symbol(Market::Fx, "USDJPY"), Some(Ccy::JPY));
    /// assert_eq!(Ccy::for_symbol(Market::Fx, "GOLD"), None);
    /// ```
    pub fn for_symbol(market: Market, symbol: &str) -> Option<Ccy> {
        match market {
            Market::CnA => Some(Ccy::CNY),
            Market::Fx => match classify_symbol(symbol) {
                SymbolShape::Fx { quote, .. } => Some(Ccy(quote)),
                _ => None,
            },
        }
    }
}

impl fmt::Display for Ccy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for Ccy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Ccy({})", self.as_str())
    }
}

impl FromStr for Ccy {
    type Err = CcyError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ccy::new(s)
    }
}

impl Serialize for Ccy {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Ccy {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(de::Error::custom)
    }
}

/// ISO 4217 minor unit (decimal places) of a currency: 0 for JPY, KRW, VND and the other
/// zero-decimal currencies, 3 for BHD, KWD and the other three-decimal currencies, 4 for CLF and
/// UYW, and 2 for everything else (including CNY, USD, EUR, CNH, and precious metals).
pub fn ccy_minor_dp(ccy: Ccy) -> u8 {
    match &ccy.0 {
        b"BIF" | b"CLP" | b"DJF" | b"GNF" | b"ISK" | b"JPY" | b"KMF" | b"KRW" | b"PYG" | b"RWF" | b"UGX" | b"UYI"
        | b"VND" | b"VUV" | b"XAF" | b"XOF" | b"XPF" => 0,
        b"BHD" | b"IQD" | b"JOD" | b"KWD" | b"LYD" | b"OMR" | b"TND" => 3,
        b"CLF" | b"UYW" => 4,
        _ => 2,
    }
}

/// Minor-unit table: [`ccy_minor_dp`] with per-currency overrides from configuration.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CcyDp {
    overrides: BTreeMap<Ccy, u8>,
}

impl CcyDp {
    /// The ISO 4217 table without overrides.
    pub fn new() -> Self {
        Self::default()
    }

    /// Override the decimal places of one currency (at most [`AMOUNT_SCALE`]).
    pub fn set(&mut self, ccy: Ccy, dp: u8) -> Result<(), CcyError> {
        if dp > AMOUNT_SCALE {
            return Err(CcyError::TooManyDecimals { ccy, dp });
        }
        self.overrides.insert(ccy, dp);
        Ok(())
    }

    /// Decimal places of the minor unit of `ccy`.
    pub fn dp(&self, ccy: Ccy) -> u8 {
        self.overrides.get(&ccy).copied().unwrap_or_else(|| ccy_minor_dp(ccy))
    }

    /// Configured overrides.
    pub fn overrides(&self) -> &BTreeMap<Ccy, u8> {
        &self.overrides
    }
}

// ========== Classes, marks, levels ==========

/// Trade class of a position; each class is a separate track whose quantities never offset
/// another class.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum TradeClass {
    /// Cash trading.
    #[default]
    Cash = 0,
    /// Margin purchase.
    MarginBuy = 1,
    /// Short sale.
    ShortSell = 2,
}

impl TradeClass {
    /// Wire value.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Decode a wire value.
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(TradeClass::Cash),
            1 => Some(TradeClass::MarginBuy),
            2 => Some(TradeClass::ShortSell),
            _ => None,
        }
    }

    /// Text form: `cash`, `margin_buy`, `short_sell`.
    pub const fn as_str(self) -> &'static str {
        match self {
            TradeClass::Cash => "cash",
            TradeClass::MarginBuy => "margin_buy",
            TradeClass::ShortSell => "short_sell",
        }
    }
}

impl fmt::Display for TradeClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where a mark price came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum MarkKind {
    /// No price is known.
    #[default]
    None = 0,
    /// Most recent trade price.
    LastTrade = 1,
    /// Manual override.
    Manual = 2,
    /// Previous trading day's close.
    PrevClose = 3,
    /// Close frozen at the day rollover.
    Close = 4,
    /// Quote service.
    Quote = 5,
    /// Average price of seeded opening lots.
    Seed = 6,
}

impl MarkKind {
    /// Wire value.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Decode a wire value.
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(MarkKind::None),
            1 => Some(MarkKind::LastTrade),
            2 => Some(MarkKind::Manual),
            3 => Some(MarkKind::PrevClose),
            4 => Some(MarkKind::Close),
            5 => Some(MarkKind::Quote),
            6 => Some(MarkKind::Seed),
            _ => None,
        }
    }

    /// Text form, as in the serde representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            MarkKind::None => "none",
            MarkKind::LastTrade => "last_trade",
            MarkKind::Manual => "manual",
            MarkKind::PrevClose => "prev_close",
            MarkKind::Close => "close",
            MarkKind::Quote => "quote",
            MarkKind::Seed => "seed",
        }
    }
}

/// A mark price with its source and time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MarkPrice {
    /// Price.
    pub price: Price,
    /// Source.
    pub kind: MarkKind,
    /// Time of the source price (microseconds since the Unix epoch).
    pub ts_us: i64,
    /// Whether the source price is older than the freshness limit.
    pub stale: bool,
}

/// PnL level, from the top of the hierarchy down.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum PnlLevel {
    /// Whole book.
    Total = 0,
    /// Fund.
    Fund = 1,
    /// Account.
    Account = 2,
    /// Account × symbol × trade class.
    Symbol = 3,
    /// Order (including the carry row).
    Order = 4,
}

impl PnlLevel {
    /// All levels, top down.
    pub const ALL: [PnlLevel; 5] = [
        PnlLevel::Total,
        PnlLevel::Fund,
        PnlLevel::Account,
        PnlLevel::Symbol,
        PnlLevel::Order,
    ];

    /// Wire value.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Decode a wire value.
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(PnlLevel::Total),
            1 => Some(PnlLevel::Fund),
            2 => Some(PnlLevel::Account),
            3 => Some(PnlLevel::Symbol),
            4 => Some(PnlLevel::Order),
            _ => None,
        }
    }

    /// Text form: `total`, `fund`, `account`, `symbol`, `order`.
    pub const fn as_str(self) -> &'static str {
        match self {
            PnlLevel::Total => "total",
            PnlLevel::Fund => "fund",
            PnlLevel::Account => "account",
            PnlLevel::Symbol => "symbol",
            PnlLevel::Order => "order",
        }
    }

    /// Parse the text form (case-insensitive).
    pub fn parse(s: &str) -> Option<Self> {
        PnlLevel::ALL
            .into_iter()
            .find(|l| l.as_str().eq_ignore_ascii_case(s.trim()))
    }
}

// ========== Level keys ==========

/// Fund key: the fund code of a [`FullAccount`].
pub type FundId = [u8; FUND_LEN];

/// Fund code as a string.
pub fn fund_id_str(fund: &FundId) -> &str {
    std::str::from_utf8(fund).unwrap_or("")
}

/// Instrument key: market and symbol.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SymbolKey {
    /// Market.
    pub market: Market,
    /// Symbol (FIX Tag 55).
    pub symbol: Arc<str>,
}

impl SymbolKey {
    /// Key of `symbol` in `market`.
    pub fn new(market: Market, symbol: &str) -> Self {
        Self {
            market,
            symbol: Arc::from(symbol),
        }
    }
}

impl fmt::Display for SymbolKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.market, self.symbol)
    }
}

/// Symbol-level key: account × instrument × trade class.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PositionKey {
    /// Account.
    pub account: FullAccount,
    /// Instrument.
    pub sym: SymbolKey,
    /// Trade class.
    pub class: TradeClass,
}

impl PositionKey {
    /// Key of one position track.
    pub fn new(account: FullAccount, sym: SymbolKey, class: TradeClass) -> Self {
        Self { account, sym, class }
    }

    /// Fund of the account.
    pub fn fund(&self) -> FundId {
        self.account.fund
    }

    /// Market of the instrument.
    pub fn market(&self) -> Market {
        self.sym.market
    }
}

impl fmt::Display for PositionKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}/{}", self.account, self.sym, self.class)
    }
}

/// Order key. `order_id` (FIX Tag 37) is unique across trading days; `trading_day` (YYYYMMDD)
/// files the order under the day it traded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OrderKey {
    /// Trading day (YYYYMMDD).
    pub trading_day: u32,
    /// Order ID.
    pub order_id: u64,
}

impl OrderKey {
    /// Key of an order.
    pub const fn new(trading_day: u32, order_id: u64) -> Self {
        Self { trading_day, order_id }
    }
}

impl fmt::Display for OrderKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.trading_day, self.order_id)
    }
}

/// A row of the order level: the carry row (lots opened on earlier trading days) or one order of
/// the current trading day.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum OrderRow {
    /// Lots carried in from earlier trading days.
    Carry,
    /// One order.
    Order(OrderKey),
}

impl fmt::Display for OrderRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OrderRow::Carry => f.write_str("carry"),
            OrderRow::Order(k) => k.fmt(f),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    #[test]
    fn notional_is_exact() {
        assert_eq!(Amount::of(&px("100"), 2000), Some(Amount::from_units(200_000)));
        assert_eq!(Amount::of(&px("1.08345"), 100_000), Some(amt("108345")));
        assert_eq!(Amount::of(&px("151.237"), 100_000), Some(amt("15123700")));
        assert_eq!(Amount::of(&px("33.33"), 3), Some(amt("99.99")));
        assert_eq!(Amount::of(&px("109"), -500), Some(amt("-54500")));
        assert_eq!(
            Amount::of(&px("0.00000000001"), 1),
            None,
            "more places than the amount scale"
        );
        assert_eq!(
            Amount::of(
                &Price {
                    mantissa: i64::MAX,
                    scale: 0
                },
                i64::MAX
            ),
            None
        );
        assert_eq!(Amount::per_unit(&px("1.08345")), amt("1.08345"));
        assert_eq!(Amount::per_unit(&px("0.123456789012")), amt("0.1234567890"));
        assert_eq!(Amount::per_unit(&px("-0.123456789019")), amt("-0.1234567890"));
    }

    #[test]
    fn arithmetic_and_saturation() {
        let a = amt("10.5");
        let b = amt("-3.25");
        assert_eq!(a + b, amt("7.25"));
        assert_eq!(a - b, amt("13.75"));
        assert_eq!(-b, amt("3.25"));
        assert_eq!([a, b, a].iter().sum::<Amount>(), amt("17.75"));
        let mut c = a;
        c += b;
        c -= a;
        assert_eq!(c, b);
        assert_eq!(Amount::MAX + a, Amount::MAX);
        assert_eq!(Amount::MIN - a, Amount::MIN);
        assert_eq!(-Amount::MIN, Amount::MAX);
        assert_eq!(Amount::MAX.checked_add(a), None);
        assert_eq!(a.checked_sub(b), Some(amt("13.75")));
        assert_eq!(b.abs(), amt("3.25"));
        assert_eq!(a.checked_mul_qty(-4), Some(amt("-42")));
        assert_eq!(Amount::MAX.checked_mul_qty(2), None);
        assert_eq!(Amount::MAX.saturating_mul_qty(2), Amount::MAX);
        assert!(b.is_negative() && a.is_positive() && Amount::ZERO.is_zero());
    }

    #[test]
    fn rounding_to_minor_units() {
        assert_eq!(amt("1.005").ceil_to(2), amt("1.01"));
        assert_eq!(amt("1.005").floor_to(2), amt("1.00"));
        assert_eq!(amt("1.00").ceil_to(2), amt("1.00"));
        assert_eq!(amt("-1.005").ceil_to(2), amt("-1.00"));
        assert_eq!(amt("-1.005").floor_to(2), amt("-1.01"));
        assert_eq!(amt("15123.7").ceil_to(0), amt("15124"));
        assert_eq!(amt("0.0000000001").ceil_to(3), amt("0.001"));
        assert_eq!(amt("0.0000000001").ceil_to(12), amt("0.0000000001"));
        assert!(amt("1.01").is_multiple_of_unit(2));
        assert!(!amt("1.011").is_multiple_of_unit(2));
        assert!(amt("-7").is_multiple_of_unit(0));
        assert_eq!(Amount::unit(2), amt("0.01"));
        assert_eq!(Amount::unit(0), amt("1"));
        assert_eq!(Amount::MIN.floor_to(0), Amount::MIN);
        assert_eq!(Amount::MAX.ceil_to(0), Amount::MAX);
    }

    #[test]
    fn rates() {
        let rate: Ratio = "0.001".parse().unwrap();
        // Rounded up once from the exact product (worked example: CNY, USD, JPY).
        assert_eq!(amt("1005.00").mul_ratio_ceil_to(&rate, 2), Some(amt("1.01")));
        assert_eq!(amt("108345.00").mul_ratio_ceil_to(&rate, 2), Some(amt("108.35")));
        assert_eq!(amt("15123700").mul_ratio_ceil_to(&rate, 0), Some(amt("15124")));
        assert_eq!(amt("99.99").mul_ratio_ceil_to(&rate, 2), Some(amt("0.10")));
        assert_eq!(amt("200000").mul_ratio_ceil_to(&rate, 2), Some(amt("200")));
        // A product with more places than the amount scale still rounds up correctly.
        let fine: Ratio = "0.0000000001".parse().unwrap();
        assert_eq!(
            amt("1.0000000001").mul_ratio_ceil_to(&fine, 10),
            Some(amt("0.0000000002"))
        );
        assert_eq!(amt("1").mul_ratio_ceil_to(&Ratio::ZERO, 2), Some(Amount::ZERO));
        // Half to even at the amount scale.
        let half: Ratio = "0.5".parse().unwrap();
        assert_eq!(amt("0.0000000001").mul_ratio(&half), Some(Amount::ZERO));
        assert_eq!(amt("0.0000000003").mul_ratio(&half), Some(amt("0.0000000002")));
        assert_eq!(amt("-0.0000000003").mul_ratio(&half), Some(amt("-0.0000000002")));
        assert_eq!(amt("10").mul_ratio(&rate), Some(amt("0.01")));
        assert_eq!(Amount::MAX.mul_ratio(&"2".parse().unwrap()), None);
    }

    #[test]
    fn ratio_parse_and_bounds() {
        let r: Ratio = "0.0005".parse().unwrap();
        assert_eq!((r.mantissa(), r.scale()), (5, 4));
        assert_eq!(r.to_string(), "0.0005");
        assert!(!r.exceeds_one());
        assert!("1.5".parse::<Ratio>().unwrap().exceeds_one());
        assert!(!Ratio::ONE.exceeds_one());
        assert!(Ratio::ZERO.is_zero());
        assert_eq!("-0.1".parse::<Ratio>(), Err(RatioError::Negative));
        assert_eq!("0.00000000001".parse::<Ratio>(), Err(RatioError::TooPrecise(11)));
        assert!(matches!("1e-3".parse::<Ratio>(), Err(RatioError::Parse(_))));
        assert_eq!(serde_json::to_string(&r).unwrap(), "\"0.0005\"");
        assert_eq!(
            serde_json::from_str::<Ratio>("\"0.001\"").unwrap(),
            "0.001".parse().unwrap()
        );
    }

    #[test]
    fn mul_div_floor_and_average_price() {
        assert_eq!(amt("200").mul_div_floor(1, 2), Some(amt("100")));
        assert_eq!(amt("0.10").mul_div_floor(1, 3), Some(amt("0.0333333333")));
        assert_eq!(amt("-1").mul_div_floor(1, 3), Some(amt("-0.3333333334")));
        assert_eq!(amt("1").mul_div_floor(1, 0), None);
        // 206,206 / 2,000 at price scale 0 + 4 places.
        assert_eq!(amt("206206").per_qty_trunc(2000, 4), Some(px("103.1030")));
        assert_eq!(amt("-219780").per_qty_trunc(-2000, 4), Some(px("109.8900")));
        assert_eq!(amt("10").per_qty_trunc(3, 2), Some(px("3.33")));
        assert_eq!(amt("-10").per_qty_trunc(3, 2), Some(px("-3.33")));
        assert_eq!(amt("1").per_qty_trunc(3, 12), Some(px("0.333333333333")));
        assert_eq!(amt("1").per_qty_trunc(0, 2), None);
        assert_eq!(amt("1").per_qty_trunc(1, 19), None);
    }

    #[test]
    fn text_forms() {
        assert_eq!(amt("54.5").to_string(), "54.5");
        assert_eq!(amt("54.50").format_dp(2), "54.50");
        assert_eq!(amt("-0.05").to_string(), "-0.05");
        assert_eq!(amt("-0.05").format_dp(0), "-0.05");
        assert_eq!(amt("0").format_dp(2), "0.00");
        assert_eq!(amt("+7").to_string(), "7");
        assert_eq!(amt("1.1234567890").format_dp(12), "1.1234567890");
        assert_eq!(amt("1.12345678900000").to_string(), "1.123456789");
        assert_eq!(Amount::MAX.to_string().parse::<Amount>(), Ok(Amount::MAX));
        assert_eq!(Amount(-i128::MAX).to_string().parse::<Amount>(), Ok(Amount(-i128::MAX)));
        assert_eq!("".parse::<Amount>(), Err(AmountParseError::Empty));
        assert_eq!("-".parse::<Amount>(), Err(AmountParseError::Empty));
        assert_eq!(".5".parse::<Amount>(), Err(AmountParseError::MisplacedPoint));
        assert_eq!("5.".parse::<Amount>(), Err(AmountParseError::MisplacedPoint));
        assert_eq!("1.2.3".parse::<Amount>(), Err(AmountParseError::MisplacedPoint));
        assert_eq!("1e5".parse::<Amount>(), Err(AmountParseError::InvalidChar('e')));
        assert_eq!(" 1".parse::<Amount>(), Err(AmountParseError::InvalidChar(' ')));
        assert_eq!("0.00000000001".parse::<Amount>(), Err(AmountParseError::TooPrecise));
        assert_eq!(
            "99999999999999999999999999999".parse::<Amount>(),
            Err(AmountParseError::Overflow)
        );
    }

    #[test]
    fn serde_uses_decimal_strings() {
        assert_eq!(serde_json::to_string(&amt("-445.50")).unwrap(), "\"-445.5\"");
        assert_eq!(serde_json::from_str::<Amount>("\"20922.50\"").unwrap(), amt("20922.5"));
        assert_eq!(serde_json::from_str::<Amount>("12").unwrap(), amt("12"));
        assert!(serde_json::from_str::<Amount>("\"x\"").is_err());
        let ch = Charges::new(amt("110"), amt("55"));
        let json = serde_json::to_string(&ch).unwrap();
        assert_eq!(json, r#"{"fee":"110","tax":"55"}"#);
        assert_eq!(serde_json::from_str::<Charges>(&json).unwrap(), ch);
    }

    #[test]
    fn alloc_floor_gives_the_remainder_to_the_last_part() {
        assert_eq!(alloc_floor(amt("0.21"), &[1, 1], 2), vec![amt("0.10"), amt("0.11")]);
        assert_eq!(alloc_floor(amt("210"), &[1000, 1000], 2), vec![amt("105"), amt("105")]);
        assert_eq!(alloc_floor(amt("330"), &[1000, 2000], 2), vec![amt("110"), amt("220")]);
        assert_eq!(
            alloc_floor(amt("1"), &[1, 1, 1], 2),
            vec![amt("0.33"), amt("0.33"), amt("0.34")]
        );
        assert_eq!(alloc_floor(amt("7"), &[1, 1, 1], 0), vec![amt("2"), amt("2"), amt("3")]);
        assert_eq!(alloc_floor(amt("7"), &[0, 0], 0), vec![amt("0"), amt("7")]);
        assert_eq!(alloc_floor(amt("7"), &[-1, -1], 0), vec![amt("3"), amt("4")]);
        assert!(alloc_floor(amt("7"), &[], 0).is_empty());
    }

    #[test]
    fn charges_split_per_component() {
        let ch = Charges::new(amt("330"), amt("0.05"));
        assert_eq!(ch.total(), amt("330.05"));
        assert_eq!(ch.share_floor(1000, 3000, 2), Charges::new(amt("110"), amt("0.01")));
        assert_eq!(ch.share_floor(3000, 3000, 2), ch);
        assert_eq!(ch.share_floor(0, 3000, 2), Charges::ZERO);
        assert_eq!(ch.share_floor(1, 0, 2), Charges::ZERO);
        let parts = ch.alloc_floor(&[1, 2], 2);
        assert_eq!(
            parts,
            vec![
                Charges::new(amt("110"), amt("0.01")),
                Charges::new(amt("220"), amt("0.04"))
            ]
        );
        assert_eq!(parts.iter().copied().sum::<Charges>(), ch);
        assert!(ch.is_valid_for(2));
        assert!(!ch.is_valid_for(1));
        assert!(!Charges::new(amt("-1"), Amount::ZERO).is_valid_for(2));
        let mut c = ch;
        c -= Charges::new(amt("30"), Amount::ZERO);
        c += Charges::new(Amount::ZERO, amt("1"));
        assert_eq!(c, Charges::new(amt("300"), amt("1.05")));
        assert!(Charges::ZERO.is_zero());
    }

    #[test]
    fn currencies_and_minor_units() {
        assert_eq!(Ccy::new("CNY"), Ok(Ccy::CNY));
        assert!(Ccy::new("cny").is_err());
        assert!(Ccy::new("CN").is_err());
        assert_eq!(Ccy::USD.to_string(), "USD");
        assert_eq!(format!("{:?}", Ccy::JPY), "Ccy(JPY)");
        assert_eq!(serde_json::to_string(&Ccy::CNY).unwrap(), "\"CNY\"");
        assert_eq!(serde_json::from_str::<Ccy>("\"JPY\"").unwrap(), Ccy::JPY);
        assert_eq!(ccy_minor_dp(Ccy::JPY), 0);
        assert_eq!(ccy_minor_dp(Ccy::CNY), 2);
        assert_eq!(ccy_minor_dp(Ccy::USD), 2);
        assert_eq!(ccy_minor_dp("KWD".parse().unwrap()), 3);
        assert_eq!(ccy_minor_dp("KRW".parse().unwrap()), 0);
        let mut dp = CcyDp::new();
        assert_eq!(dp.dp(Ccy::JPY), 0);
        dp.set(Ccy::USD, 3).unwrap();
        assert_eq!(dp.dp(Ccy::USD), 3);
        assert!(dp.set(Ccy::USD, 11).is_err());
        assert_eq!(dp.overrides().len(), 1);
        assert_eq!(Ccy::for_symbol(Market::Fx, "EURUSD"), Some(Ccy::USD));
        assert_eq!(Ccy::for_symbol(Market::CnA, "000001"), Some(Ccy::CNY));
    }

    #[test]
    fn enums_round_trip() {
        for c in [TradeClass::Cash, TradeClass::MarginBuy, TradeClass::ShortSell] {
            assert_eq!(TradeClass::from_u8(c.as_u8()), Some(c));
            assert_eq!(serde_json::to_string(&c).unwrap(), format!("\"{}\"", c.as_str()));
        }
        for v in 0..=6 {
            let k = MarkKind::from_u8(v).unwrap();
            assert_eq!(k.as_u8(), v);
            assert_eq!(serde_json::to_string(&k).unwrap(), format!("\"{}\"", k.as_str()));
        }
        assert_eq!(MarkKind::from_u8(7), None);
        for l in PnlLevel::ALL {
            assert_eq!(PnlLevel::from_u8(l.as_u8()), Some(l));
            assert_eq!(PnlLevel::parse(&l.as_str().to_uppercase()), Some(l));
        }
        assert_eq!(ChargeSource::from_u8(1), Some(ChargeSource::Report));
        assert_eq!(serde_json::to_string(&ChargeSource::Config).unwrap(), "\"config\"");
        assert_eq!(ChargeSource::Report.as_str(), "report");
    }

    #[test]
    fn keys_order_and_display() {
        let fa: FullAccount = "A0010000001".parse().unwrap();
        let key = PositionKey::new(fa, SymbolKey::new(Market::CnA, "600519"), TradeClass::Cash);
        assert_eq!(key.to_string(), "A0010000001/cna:600519/cash");
        assert_eq!(fund_id_str(&key.fund()), "A001");
        assert_eq!(key.market(), Market::CnA);
        let o = OrderKey::new(20261030, 7);
        assert!(OrderRow::Carry < OrderRow::Order(o));
        assert_eq!(OrderRow::Order(o).to_string(), "20261030:7");
        assert_eq!(OrderRow::Carry.to_string(), "carry");
    }

    proptest::proptest! {
        #[test]
        fn prop_text_round_trip(raw in proptest::num::i128::ANY, dp in 0u8..=12) {
            let a = Amount(raw);
            if raw != i128::MIN {
                proptest::prop_assert_eq!(a.to_string().parse::<Amount>(), Ok(a));
                proptest::prop_assert_eq!(a.format_dp(dp).parse::<Amount>(), Ok(a));
            }
        }

        #[test]
        fn prop_alloc_floor_sums_exactly(
            total in -1_000_000_000_000_000i128..1_000_000_000_000_000_000i128,
            weights in proptest::collection::vec(0i64..1_000_000_000_000, 1..12),
            dp in 0u8..=4,
        ) {
            let total = Amount(total).floor_to(dp);
            let parts = alloc_floor(total, &weights, dp);
            proptest::prop_assert_eq!(parts.len(), weights.len());
            proptest::prop_assert_eq!(parts.iter().sum::<Amount>(), total);
            let sum: i128 = weights.iter().map(|&w| i128::from(w)).sum();
            for (p, &w) in parts.iter().zip(&weights).take(weights.len() - 1) {
                proptest::prop_assert!(p.is_multiple_of_unit(dp));
                // Never more than the exact proportional share.
                if sum > 0 {
                    proptest::prop_assert!(p.0 * sum <= total.0 * i128::from(w));
                }
                if !total.is_negative() {
                    proptest::prop_assert!(!p.is_negative());
                }
            }
            if !total.is_negative() {
                proptest::prop_assert!(!parts[parts.len() - 1].is_negative());
            }
        }

        #[test]
        fn prop_ceil_charge_is_tight(raw in 0i128..100_000_000_000_000_000_000, rate_m in 0i64..=100_000, rate_s in 0u8..=8, dp in 0u8..=4) {
            let notional = Amount(raw);
            let Ok(rate) = Ratio::new(rate_m, rate_s) else { return Ok(()); };
            if rate.exceeds_one() { return Ok(()); }
            let fee = notional.mul_ratio_ceil_to(&rate, dp).unwrap();
            // fee is the smallest multiple of the minor unit not below the exact product.
            let exact_scaled = notional.0 * i128::from(rate.mantissa());
            let scale = 10i128.pow(u32::from(rate.scale()));
            proptest::prop_assert!(fee.is_multiple_of_unit(dp));
            proptest::prop_assert!(fee.0 * scale >= exact_scaled);
            proptest::prop_assert!((fee - Amount::unit(dp)).0 * scale < exact_scaled);
        }
    }
}
