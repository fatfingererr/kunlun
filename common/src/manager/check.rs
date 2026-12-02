//! Field rules shared by the manager protocol, the directory snapshots ([`crate::directory`]),
//! the system store (K28, [`crate::system_store`]) and the system queries of the data service.
//!
//! Every check returns a short English reason on failure; the caller decides which error code it
//! becomes (see [`super::ParamError`]).

use crate::account_id::FUND_LEN;
use crate::market::{classify_symbol, Market, SymbolShape};

/// Longest idempotency key (the JSON `request_id` of a [`super::Call`]): a UUID in text form.
pub const MAX_REQUEST_ID_CHARS: usize = 36;
/// Length of a ULID in Crockford base32.
pub const ULID_LEN: usize = 26;
/// Shortest username.
pub const MIN_USERNAME_CHARS: usize = 3;
/// Longest username.
pub const MAX_USERNAME_CHARS: usize = 32;
/// Shortest password the password policy accepts.
pub const MIN_PASSWORD_CHARS: usize = 10;
/// Longest password in bytes, the same limit as the trading login.
pub const MAX_PASSWORD_BYTES: usize = 256;
/// Longest display name of a user, fund or account.
pub const MAX_NAME_CHARS: usize = 64;
/// Widest fund name in display columns: 24 columns hold 12 Chinese characters or 24 Latin
/// letters ([`display_width`]).
pub const MAX_FUND_NAME_WIDTH: usize = 24;
/// Longest free-text reason.
pub const MAX_REASON_CHARS: usize = 256;
/// Decimal places of a cost price, fee or tax (`DECIMAL(38,10)`).
pub const MAX_DECIMAL_PLACES: usize = 10;
/// Integer digits of a cost price, fee or tax (`DECIMAL(38,10)`).
pub const MAX_DECIMAL_INTEGER_DIGITS: usize = 28;
/// Decimal places of the cost basis of a transfer of shares (a price per share).
pub const MAX_COST_BASIS_PLACES: usize = 4;
/// Longest table or column name.
pub const MAX_IDENTIFIER_CHARS: usize = 64;
/// Longest opaque page cursor.
pub const MAX_CURSOR_CHARS: usize = 256;

/// A fund code as it may appear in an account: four ASCII letters or digits.
pub fn check_fund_code(code: &str) -> Result<(), String> {
    if code.len() != FUND_LEN || !code.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(format!("fund code {code:?} is not four letters or digits"));
    }
    Ok(())
}

/// The code of a fund being created: four uppercase ASCII letters or digits (`[0-9A-Z]{4}`).
pub fn check_new_fund_code(code: &str) -> Result<(), String> {
    if code.len() != FUND_LEN || !code.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_uppercase()) {
        return Err(format!("fund code {code:?} is not four uppercase letters or digits"));
    }
    Ok(())
}

/// A username: 3–32 ASCII letters, digits, `.`, `_` or `-`.
pub fn check_username(name: &str) -> Result<(), String> {
    let n = name.len();
    if !(MIN_USERNAME_CHARS..=MAX_USERNAME_CHARS).contains(&n) {
        return Err(format!(
            "username must have {MIN_USERNAME_CHARS}-{MAX_USERNAME_CHARS} characters, got {n}"
        ));
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(format!(
            "username {name:?} may only hold letters, digits, '.', '_' and '-'"
        ));
    }
    Ok(())
}

/// The shape every password field must have: 1–[`MAX_PASSWORD_BYTES`] bytes without control
/// characters. The policy ([`password_policy`]) is checked separately because breaking it has
/// its own error code (E2301).
pub fn check_password_field(field: &str, pw: &str) -> Result<(), String> {
    if pw.is_empty() {
        return Err(format!("{field} must not be empty"));
    }
    if pw.len() > MAX_PASSWORD_BYTES {
        return Err(format!("{field} is longer than {MAX_PASSWORD_BYTES} bytes"));
    }
    if pw.chars().any(char::is_control) {
        return Err(format!("{field} must not contain control characters"));
    }
    Ok(())
}

/// The password policy: at least [`MIN_PASSWORD_CHARS`] characters.
pub fn password_policy(pw: &str) -> Result<(), String> {
    let n = pw.chars().count();
    if n < MIN_PASSWORD_CHARS {
        return Err(format!(
            "password must have at least {MIN_PASSWORD_CHARS} characters, got {n}"
        ));
    }
    Ok(())
}

/// An idempotency key: 1–36 ASCII letters, digits, `-` or `_`.
pub fn check_request_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > MAX_REQUEST_ID_CHARS {
        return Err(format!(
            "request_id must have 1-{MAX_REQUEST_ID_CHARS} characters, got {}",
            id.len()
        ));
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(format!("request_id {id:?} may only hold letters, digits, '-' and '_'"));
    }
    Ok(())
}

/// A ULID: 26 uppercase Crockford base32 characters (no `I`, `L`, `O`, `U`), the first at most
/// `7` so the value fits 128 bits.
pub fn check_ulid(field: &str, s: &str) -> Result<(), String> {
    let b = s.as_bytes();
    let crockford = |c: u8| c.is_ascii_digit() || (c.is_ascii_uppercase() && !matches!(c, b'I' | b'L' | b'O' | b'U'));
    if b.len() != ULID_LEN || !b.iter().all(|&c| crockford(c)) || b[0] > b'7' {
        return Err(format!("{field} {s:?} is not a ULID"));
    }
    Ok(())
}

/// Display width of text in columns: characters of East Asian scripts (Chinese, Japanese, Korean)
/// and full-width forms take two columns, every other character one.
pub fn display_width(s: &str) -> usize {
    s.chars().map(|c| if is_wide(c) { 2 } else { 1 }).sum()
}

/// Whether a character takes two columns: CJK ideographs (unified, extensions, compatibility),
/// CJK symbols and punctuation, kana, Bopomofo, Hangul, Yi, and full-width forms.
fn is_wide(c: char) -> bool {
    matches!(
        c as u32,
        0x1100..=0x115F
            | 0x2E80..=0x303E
            | 0x3041..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA000..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x20000..=0x3FFFD
    )
}

/// A fund name: any script (Simplified or Traditional Chinese, English, …), not empty, without
/// control characters or spaces at either end, at most [`MAX_FUND_NAME_WIDTH`] columns wide.
pub fn check_fund_name(s: &str) -> Result<(), String> {
    if s.trim().is_empty() {
        return Err("fund name must not be empty".into());
    }
    if s.trim() != s {
        return Err("fund name must not start or end with spaces".into());
    }
    if s.chars().any(char::is_control) {
        return Err("fund name must not contain control characters".into());
    }
    let width = display_width(s);
    if width > MAX_FUND_NAME_WIDTH {
        return Err(format!(
            "fund name is {width} columns wide; at most {MAX_FUND_NAME_WIDTH} are allowed (12 Chinese characters or 24 Latin letters)"
        ));
    }
    Ok(())
}

/// Free text of at most `max_chars` characters without control characters; empty text passes
/// only when `allow_empty`.
pub fn check_text(field: &str, s: &str, max_chars: usize, allow_empty: bool) -> Result<(), String> {
    if s.is_empty() && !allow_empty {
        return Err(format!("{field} must not be empty"));
    }
    let n = s.chars().count();
    if n > max_chars {
        return Err(format!("{field} has {n} characters; at most {max_chars} are allowed"));
    }
    if s.chars().any(char::is_control) {
        return Err(format!("{field} must not contain control characters"));
    }
    Ok(())
}

/// A non-negative decimal string as stored in `DECIMAL(38,10)`: digits, an optional point
/// followed by 1–10 digits, at most 28 integer digits.
pub fn check_decimal(field: &str, s: &str) -> Result<(), String> {
    let (int, frac) = match s.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (s, None),
    };
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    let frac_ok = frac.is_none_or(|f| digits(f) && f.len() <= MAX_DECIMAL_PLACES);
    if !digits(int) || int.len() > MAX_DECIMAL_INTEGER_DIGITS || !frac_ok {
        return Err(format!(
            "{field} {s:?} is not a non-negative decimal with at most {MAX_DECIMAL_PLACES} decimal places"
        ));
    }
    Ok(())
}

/// A decimal string that may be negative, as stored in `DECIMAL(38,10)`: an optional `-` followed
/// by what [`check_decimal`] accepts.
pub fn check_signed_decimal(field: &str, s: &str) -> Result<(), String> {
    let body = s.strip_prefix('-').unwrap_or(s);
    check_decimal(field, body)
        .map_err(|_| format!("{field} {s:?} is not a decimal with at most {MAX_DECIMAL_PLACES} decimal places"))
}

/// The cost basis of a transfer of shares: a decimal string ([`check_decimal`]) above 0 with at
/// most [`MAX_COST_BASIS_PLACES`] decimal places.
pub fn check_cost_basis(field: &str, s: &str) -> Result<(), String> {
    let refused =
        || format!("{field} {s:?} is not a decimal above 0 with at most {MAX_COST_BASIS_PLACES} decimal places");
    check_decimal(field, s).map_err(|_| refused())?;
    let places = s.split_once('.').map_or(0, |(_, f)| f.len());
    if places > MAX_COST_BASIS_PLACES || !s.bytes().any(|b| (b'1'..=b'9').contains(&b)) {
        return Err(refused());
    }
    Ok(())
}

/// A table or column name: a lowercase ASCII letter followed by lowercase letters, digits or
/// `_`, at most [`MAX_IDENTIFIER_CHARS`] characters.
pub fn check_identifier(field: &str, s: &str) -> Result<(), String> {
    let b = s.as_bytes();
    let ok = !b.is_empty()
        && b.len() <= MAX_IDENTIFIER_CHARS
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_');
    if !ok {
        return Err(format!("{field} {s:?} is not a lowercase identifier"));
    }
    Ok(())
}

/// A calendar day `YYYYMMDD` between 1990-01-01 and 2999-12-31 with a month 1–12 and a day 1–31.
pub fn check_day(field: &str, day: u32) -> Result<(), String> {
    let (y, m, d) = (day / 10_000, (day / 100) % 100, day % 100);
    if !(1990..=2999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return Err(format!("{field} {day} is not a YYYYMMDD day"));
    }
    Ok(())
}

/// An opaque page cursor: 1–[`MAX_CURSOR_CHARS`] printable ASCII characters.
pub fn check_cursor(cursor: &str) -> Result<(), String> {
    if cursor.is_empty() || cursor.len() > MAX_CURSOR_CHARS || !cursor.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(format!(
            "cursor must have 1-{MAX_CURSOR_CHARS} printable ASCII characters"
        ));
    }
    Ok(())
}

/// A stock a fund bank may hold: an A-share symbol of the Shanghai or Shenzhen exchange.
pub fn check_bank_stock(market: Market, symbol: &str) -> Result<(), String> {
    if market != Market::CnA {
        return Err(format!("bank stock must be an A-share, got market {}", market.as_str()));
    }
    if !matches!(classify_symbol(symbol), SymbolShape::CnA(_)) {
        return Err(format!("symbol {symbol:?} is not an A-share symbol"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_width_counts_east_asian_characters_twice() {
        assert_eq!(display_width("A001"), 4);
        assert_eq!(display_width("昆仑一号"), 8);
        assert_eq!(display_width("崑崙壹號"), 8, "Traditional Chinese");
        assert_eq!(display_width("Kunlun 一号"), 11);
        assert_eq!(display_width("ＡＢ"), 4, "full-width letters");
        assert_eq!(display_width("　"), 2, "ideographic space");
        assert_eq!(display_width(""), 0);
    }

    #[test]
    fn fund_names_hold_twelve_chinese_characters_or_twenty_four_letters() {
        assert!(
            check_fund_name("昆仑价值成长一号基金十二").is_ok(),
            "12 Chinese characters"
        );
        assert!(
            check_fund_name("崑崙價值成長壹號基金十二").is_ok(),
            "12 Traditional characters"
        );
        assert!(
            check_fund_name("昆仑价值成长一号基金十二三").is_err(),
            "13 Chinese characters"
        );
        assert!(
            check_fund_name("Kunlun Value Growth Fund").is_ok(),
            "24 letters and spaces"
        );
        assert!(check_fund_name("Kunlun Value Growth Fund1").is_err(), "25 columns");
        assert!(check_fund_name("昆仑 Alpha 一号").is_ok());
        assert!(check_fund_name("A0001").is_ok());
    }

    #[test]
    fn fund_names_refuse_blank_padded_and_control_text() {
        assert!(check_fund_name("").is_err());
        assert!(check_fund_name("   ").is_err());
        assert!(check_fund_name("　").is_err(), "an ideographic space alone is blank");
        assert!(check_fund_name(" 昆仑").is_err());
        assert!(check_fund_name("昆仑 ").is_err());
        assert!(check_fund_name(
            "昆
仑"
        )
        .is_err());
    }

    #[test]
    fn fund_codes() {
        assert!(check_fund_code("A001").is_ok());
        assert!(
            check_fund_code("a0b1").is_ok(),
            "existing funds may hold lowercase letters"
        );
        for bad in ["A01", "A0011", "A-01", "", "Ａ001"] {
            assert!(check_fund_code(bad).is_err(), "{bad}");
        }
        assert!(check_new_fund_code("B001").is_ok());
        assert!(check_new_fund_code("ZZ99").is_ok());
        for bad in ["b001", "B00", "B0011", "B 01"] {
            assert!(check_new_fund_code(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn usernames_passwords_and_request_ids() {
        assert!(check_username("mgr01").is_ok());
        assert!(check_username("a.b_c-d").is_ok());
        for bad in ["ab", &"x".repeat(33), "mgr 01", "經理"] {
            assert!(check_username(bad).is_err(), "{bad}");
        }
        assert!(check_password_field("password", "短密码也可以通过字段检查").is_ok());
        assert!(check_password_field("password", "").is_err());
        assert!(check_password_field("password", &"x".repeat(257)).is_err());
        assert!(check_password_field("password", "tab\there").is_err());
        assert!(password_policy("0123456789").is_ok());
        assert!(
            password_policy("密码密码密码密码密码").is_ok(),
            "the policy counts characters"
        );
        assert!(password_policy("012345678").is_err());
        assert!(check_request_id("6f1c2d3e-0000-4000-8000-123456789abc").is_ok());
        assert!(check_request_id("r-77").is_ok());
        for bad in ["", &"r".repeat(37), "r 77", "r/77"] {
            assert!(check_request_id(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn ulids() {
        assert!(check_ulid("uid", "01JD0000000000000000000000").is_ok());
        assert!(check_ulid("uid", "7ZZZZZZZZZZZZZZZZZZZZZZZZZ").is_ok());
        for bad in [
            "01JD",
            "01jd0000000000000000000000",
            "8ZZZZZZZZZZZZZZZZZZZZZZZZZ",
            "01JD000000000000000000000I",
            "01JD000000000000000000000U",
        ] {
            assert!(check_ulid("uid", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn text_decimals_identifiers_days() {
        assert!(check_text("name", "茅台账户", 4, false).is_ok());
        assert!(check_text("name", "茅台账户一", 4, false).is_err());
        assert!(check_text("name", "", 4, true).is_ok());
        assert!(check_text("name", "", 4, false).is_err());
        assert!(check_text("name", "a\nb", 4, false).is_err());
        for ok in ["0", "1500", "1500.00", "0.0000000001", &"9".repeat(28)] {
            assert!(check_decimal("px", ok).is_ok(), "{ok}");
        }
        for bad in ["", "-1", "1.", ".5", "1.00000000001", "1e3", &"9".repeat(29), "1,000"] {
            assert!(check_decimal("px", bad).is_err(), "{bad}");
        }
        for ok in ["0", "-0.5", "3000", "-3000.0000000001", "-1500"] {
            assert!(check_signed_decimal("transfer_pnl", ok).is_ok(), "{ok}");
        }
        for bad in ["", "-", "--1", "+1", "-.5", "-1.00000000001", "1e3"] {
            assert!(check_signed_decimal("transfer_pnl", bad).is_err(), "{bad}");
        }
        assert!(check_identifier("table", "ledger_txn").is_ok());
        for bad in ["", "Ledger", "1table", "ledger-txn", &"a".repeat(65)] {
            assert!(check_identifier("table", bad).is_err(), "{bad}");
        }
        assert!(check_day("day", 20261102).is_ok());
        for bad in [0, 20261301, 20261100, 19891231, 30000101] {
            assert!(check_day("day", bad).is_err(), "{bad}");
        }
        assert!(check_cursor("1234").is_ok());
        assert!(check_cursor("").is_err());
        assert!(check_cursor("a b").is_err());
    }

    #[test]
    fn cost_bases_are_above_zero_with_four_places_at_most() {
        for ok in ["12", "12.5", "1500.00", "0.0001", "9.9999", "0012.3400"] {
            assert!(check_cost_basis("cost_basis", ok).is_ok(), "{ok}");
        }
        for bad in [
            "", "0", "0.0000", "-12", "12.34567", "12.50000", "1e3", ".5", "12.", "1,500", " 12",
        ] {
            let err = check_cost_basis("cost_basis", bad).unwrap_err();
            assert!(
                err.starts_with("cost_basis") && err.contains("above 0 with at most 4 decimal places"),
                "{bad}: {err}"
            );
        }
    }

    #[test]
    fn bank_stocks_are_a_shares() {
        assert!(check_bank_stock(Market::CnA, "600519").is_ok());
        assert!(check_bank_stock(Market::CnA, "000001").is_ok());
        assert!(check_bank_stock(Market::CnA, "60019").is_err());
        assert!(check_bank_stock(Market::Fx, "EURUSD").is_err());
    }
}
