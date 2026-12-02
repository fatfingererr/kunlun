//! Cryptography-related shared utilities
//!
//! Provides basic cryptographic helper functions shared across services, such
//! as constant-time comparison, centralized in a single implementation to
//! avoid duplicating error-prone timing-safe code everywhere.

use subtle::ConstantTimeEq;

/// Constant-time comparison of two byte slices
///
/// Used for equality checks of sensitive data such as MACs / HMACs, avoiding
/// timing attacks that leak information through early returns.
/// Semantics:
/// - Returns `false` immediately when the lengths differ.
/// - When the lengths match, comparison time is independent of where the
///   contents differ (constant time).
pub fn ct_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_equal_slices() {
        let a = [1u8, 2, 3, 4];
        let b = [1u8, 2, 3, 4];
        assert!(ct_eq_bytes(&a, &b));
    }

    #[test]
    fn test_different_content_same_len() {
        let a = [1u8, 2, 3, 4];
        let b = [1u8, 2, 3, 5];
        assert!(!ct_eq_bytes(&a, &b));
    }

    #[test]
    fn test_different_len() {
        let a = [1u8, 2, 3];
        let b = [1u8, 2, 3, 4];
        assert!(!ct_eq_bytes(&a, &b));
    }

    #[test]
    fn test_both_empty() {
        let a: [u8; 0] = [];
        let b: [u8; 0] = [];
        assert!(ct_eq_bytes(&a, &b));
    }
}
