//! Filled amount and average fill price of an order, from its `AvgPx` (Tag 6, the volume-weighted
//! price of its fills) and its filled quantity in shares or units:
//!
//! | Figure | Value |
//! |---|---|
//! | Filled amount | `avg_px x filled`, i.e. the sum of `price x quantity` over the fills, rounded to two decimals |
//! | Average fill price | the filled amount divided by the filled quantity, i.e. `avg_px`, rounded to two decimals |
//!
//! Rounding is half away from zero and exact (integer arithmetic). Without a fill or without an
//! average price there is no figure.
//!
//! Amounts of the positions tab ([`Amount`], ten decimal places) show rounded to cents the same
//! way, with thousands separators ([`grouped`]: `3,000,000.00`, `-12,345.60`); an amount field
//! takes them back with or without the separators ([`parse_grouped`]); whole quantities show with
//! the same separators ([`grouped_int`]: `300,000`).

use kunlun_client::{Amount, Price};

/// `mantissa / 10^scale` rounded to two decimals, as text (`443400.00`).
pub fn cents_text(mantissa: i128, scale: u8) -> Option<String> {
    let cents = if scale >= 2 {
        let div = 10i128.checked_pow(u32::from(scale - 2))?;
        let half = div / 2;
        let rounded = if mantissa >= 0 {
            mantissa.checked_add(half)?
        } else {
            mantissa.checked_sub(half)?
        };
        rounded / div
    } else {
        mantissa.checked_mul(10i128.checked_pow(u32::from(2 - scale))?)?
    };
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    Some(format!("{sign}{}.{:02}", abs / 100, abs % 100))
}

/// Filled amount of an order with average fill price `avg` and `filled` shares or units.
pub fn filled_amount(avg: Option<Price>, filled: u64) -> Option<String> {
    let avg = avg.filter(|_| filled > 0)?;
    cents_text(avg.notional(filled)?, avg.scale)
}

/// Average fill price per share or unit of an order with average fill price `avg` and `filled`
/// shares or units, with two decimals.
pub fn avg_fill_price(avg: Option<Price>, filled: u64) -> Option<String> {
    let avg = avg.filter(|_| filled > 0)?;
    cents_text(i128::from(avg.mantissa), avg.scale)
}

/// Raw [`Amount`] units in one cent.
const RAW_PER_CENT: i128 = 100_000_000;

/// `amount` in whole cents, rounded half away from zero.
pub fn cents(amount: Amount) -> i128 {
    let (q, r) = (amount.0 / RAW_PER_CENT, amount.0 % RAW_PER_CENT);
    if r.abs() * 2 >= RAW_PER_CENT {
        q + amount.0.signum()
    } else {
        q
    }
}

/// `amount` rounded half away from zero to whole cents.
pub fn round_cents(amount: Amount) -> Amount {
    Amount(cents(amount).saturating_mul(RAW_PER_CENT))
}

/// Digits of `n` with a comma between every group of three (`3,000,000`).
fn thousands(n: u128) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A whole number with thousands separators: `300,000`, `-1,234,567`, `0`.
pub fn grouped_int(n: i64) -> String {
    let sign = if n < 0 { "-" } else { "" };
    format!("{sign}{}", thousands(u128::from(n.unsigned_abs())))
}

/// `amount` rounded to cents (as [`cents_text`]) with thousands separators: `3,000,000.00`,
/// `-12,345.60`, `0.00`.
pub fn grouped(amount: Amount) -> String {
    let c = cents(amount);
    let sign = if c < 0 { "-" } else { "" };
    let abs = c.unsigned_abs();
    format!("{sign}{}.{:02}", thousands(abs / 100), abs % 100)
}

/// Parses a positive amount with at most two decimals, written with or without thousands
/// separators (`3,000,000.00`, `818700`, `1,234.5`). Commas are taken only between groups of
/// three digits of the whole part; signs, zero, more decimals and any other character are refused.
pub fn parse_grouped(s: &str) -> Option<Amount> {
    let s = s.trim();
    let (whole, frac) = match s.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (s, None),
    };
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    let mut groups = whole.split(',');
    let first = groups.next()?;
    if !digits(first) || (whole.contains(',') && first.len() > 3) {
        return None;
    }
    let mut plain = first.to_string();
    for g in groups {
        if g.len() != 3 || !digits(g) {
            return None;
        }
        plain.push_str(g);
    }
    if let Some(f) = frac {
        if f.len() > 2 || !digits(f) {
            return None;
        }
        plain.push('.');
        plain.push_str(f);
    }
    plain.parse::<Amount>().ok().filter(|a| a.is_positive())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(m: i64, s: u8) -> Price {
        Price::new(m, s).unwrap()
    }

    #[test]
    fn amounts_and_fill_prices_round_to_cents() {
        assert_eq!(filled_amount(Some(px(147_800, 2)), 300).as_deref(), Some("443400.00"));
        assert_eq!(filled_amount(Some(px(1478, 0)), 300).as_deref(), Some("443400.00"));
        // 100 at 1460.00 and 200 at 1466.49: average 1464.3266..., amount 439298.00.
        assert_eq!(
            filled_amount(Some(px(14_643_266_667, 7)), 300).as_deref(),
            Some("439298.00")
        );
        assert_eq!(
            avg_fill_price(Some(px(14_643_266_667, 7)), 300).as_deref(),
            Some("1464.33")
        );
        assert_eq!(
            avg_fill_price(Some(px(1_464_325, 3)), 300).as_deref(),
            Some("1464.33"),
            "half away from zero"
        );
        assert_eq!(filled_amount(Some(px(108_345, 5)), 1_000).as_deref(), Some("1083.45"));
        assert_eq!(filled_amount(None, 300), None);
        assert_eq!(filled_amount(Some(px(147_800, 2)), 0), None, "nothing filled");
        assert_eq!(avg_fill_price(Some(px(147_800, 2)), 0), None);
        assert_eq!(cents_text(-1_005, 3).as_deref(), Some("-1.01"));
    }

    fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    #[test]
    fn grouped_amounts_round_to_cents_with_separators() {
        let table = [
            ("3000000", "3,000,000.00"),
            ("-12345.6", "-12,345.60"),
            ("999.995", "1,000.00"),
            ("0", "0.00"),
        ];
        for (value, text) in table {
            assert_eq!(grouped(amt(value)), text, "{value}");
        }
        let more = [
            ("1", "1.00"),
            ("12", "12.00"),
            ("123.456", "123.46"),
            ("1234", "1,234.00"),
            ("123456.789", "123,456.79"),
            ("-0.004", "0.00"),
            ("-0.005", "-0.01"),
            ("-999.995", "-1,000.00"),
            ("1000000000.0000000001", "1,000,000,000.00"),
        ];
        for (value, text) in more {
            assert_eq!(grouped(amt(value)), text, "{value}");
        }
        // The same rounding as the order list's amounts.
        for raw in [
            0_i128,
            1,
            49_999_999,
            50_000_000,
            -50_000_000,
            1_234_567_890_123,
            -987_654_321_000,
        ] {
            let plain = cents_text(raw, 10).unwrap();
            assert_eq!(grouped(Amount(raw)).replace(',', ""), plain, "{raw}");
        }
        assert!(
            grouped(Amount::MAX).ends_with(",730,371.59"),
            "no overflow at the bounds"
        );
        assert!(grouped(Amount::MIN).starts_with('-'));
    }

    #[test]
    fn whole_numbers_take_separators_too() {
        let table = [
            (0, "0"),
            (999, "999"),
            (1_000, "1,000"),
            (300_000, "300,000"),
            (-1_234_567, "-1,234,567"),
        ];
        for (n, text) in table {
            assert_eq!(grouped_int(n), text, "{n}");
        }
        assert_eq!(grouped_int(i64::MIN), "-9,223,372,036,854,775,808");
    }

    #[test]
    fn amount_fields_take_grouped_or_plain_positive_numbers() {
        let ok = [
            ("3,000,000.00", "3000000"),
            ("3000000", "3000000"),
            ("818700", "818700"),
            (" 1,234.5 ", "1234.5"),
            ("0.01", "0.01"),
            ("12.30", "12.3"),
            ("999", "999"),
            ("1,000", "1000"),
            ("007", "7"),
        ];
        for (text, value) in ok {
            assert_eq!(parse_grouped(text), Some(amt(value)), "{text}");
        }
        let bad = [
            "",
            "  ",
            "0",
            "0.00",
            "-5",
            "+5",
            "1.",
            ".5",
            "1.234",
            "1,2",
            "1,23",
            "1,2345",
            ",123",
            "123,",
            "1,,234",
            "1234,567",
            "1,234,56",
            "1 000",
            "1e3",
            "abc",
            "1.2.3",
            "1,234.5,6",
            "１２",
        ];
        for text in bad {
            assert_eq!(parse_grouped(text), None, "{text}");
        }
        // What `grouped` writes reads back.
        for value in ["3000000", "1234.5", "0.01", "987654321.99"] {
            assert_eq!(parse_grouped(&grouped(amt(value))), Some(amt(value)), "{value}");
        }
    }
}
