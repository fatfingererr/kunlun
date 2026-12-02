//! [`InlineTagResolver`] builds full_account from FIX Tags 57 and 1.
//!
//! Validation rules:
//! - Tag 1 contains exactly seven ASCII digits.
//! - Tag 57 contains exactly four ASCII alphanumeric characters.
//!
//! Build full_account only when both pass, checking Tag 1 before Tag 57. Applies to 35=8 and 35=9.

use kunlun_common::account_id::{FullAccount, ACCOUNT_LEN, FUND_LEN};
use kunlun_common::fix_protocol::dialect::first_field;
use kunlun_common::fix_protocol::tags;

use super::{AccountResolver, ResolveMiss};

/// Account resolver reading Tags 57 and 1.
#[derive(Debug, Default, Clone, Copy)]
pub struct InlineTagResolver;

fn validate_account(raw: &str) -> Result<&str, ResolveMiss> {
    if raw.is_empty() {
        return Err(ResolveMiss::AccountMissing);
    }
    if raw.len() != ACCOUNT_LEN || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ResolveMiss::AccountFormat);
    }
    Ok(raw)
}

fn validate_fund(raw: &str) -> Result<&str, ResolveMiss> {
    if raw.is_empty() {
        return Err(ResolveMiss::FundMissing);
    }
    if raw.len() != FUND_LEN || !raw.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(ResolveMiss::FundFormat);
    }
    Ok(raw)
}

impl AccountResolver for InlineTagResolver {
    fn name(&self) -> &'static str {
        "inline_57_1"
    }

    fn resolve(&self, raw_fix: &[u8]) -> Result<FullAccount, ResolveMiss> {
        let account = first_field(raw_fix, tags::ACCOUNT).unwrap_or_default();
        let fund = first_field(raw_fix, tags::TARGET_SUB_ID).unwrap_or_default();
        let account = validate_account(account.trim())?;
        let fund = validate_fund(fund.trim())?;
        FullAccount::new(fund.as_bytes(), account.as_bytes()).map_err(|_| ResolveMiss::FundFormat)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fix(fields: &[(u32, &str)]) -> Vec<u8> {
        kunlun_common::fix_protocol::build_fix_message(fields)
    }

    #[test]
    fn resolves_fund_and_account() {
        let raw = fix(&[
            (35, "8"),
            (49, "KUNLUN-FX"),
            (56, "KUNLUN-ORD"),
            (34, "1"),
            (57, "A001"),
            (1, "0000001"),
            (37, "1"),
        ]);
        let fa = InlineTagResolver.resolve(&raw).unwrap();
        assert_eq!(fa.to_string(), "A0010000001");
        assert_eq!(fa.fund_str(), "A001");
        assert_eq!(fa.account_str(), "0000001");
    }

    #[test]
    fn cancel_reject_is_supported() {
        let raw = fix(&[(35, "9"), (57, "B9Z1"), (1, "1234567"), (37, "77")]);
        assert_eq!(InlineTagResolver.resolve(&raw).unwrap().to_string(), "B9Z11234567");
    }

    #[test]
    fn missing_or_malformed_tags_are_reported() {
        let r = InlineTagResolver;
        assert_eq!(
            r.resolve(&fix(&[(35, "8"), (57, "A001")])),
            Err(ResolveMiss::AccountMissing)
        );
        assert_eq!(
            r.resolve(&fix(&[(35, "8"), (57, "A001"), (1, "123")])),
            Err(ResolveMiss::AccountFormat)
        );
        assert_eq!(
            r.resolve(&fix(&[(35, "8"), (57, "A001"), (1, "00000x1")])),
            Err(ResolveMiss::AccountFormat)
        );
        assert_eq!(
            r.resolve(&fix(&[(35, "8"), (1, "0000001")])),
            Err(ResolveMiss::FundMissing)
        );
        assert_eq!(
            r.resolve(&fix(&[(35, "8"), (57, "A0"), (1, "0000001")])),
            Err(ResolveMiss::FundFormat)
        );
        assert_eq!(
            r.resolve(&fix(&[(35, "8"), (57, "A-01"), (1, "0000001")])),
            Err(ResolveMiss::FundFormat)
        );
        // Check Tag 1 first.
        assert_eq!(r.resolve(&fix(&[(35, "8")])), Err(ResolveMiss::AccountMissing));
        assert_eq!(ResolveMiss::FundFormat.reason_code(), "missing_57_or_1");
    }
}
