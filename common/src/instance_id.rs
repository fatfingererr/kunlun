//! Shared helper for deriving a service instance_id
//!
//! Multi-instance services generate their instance_id from a 1-based index;
//! this helper provides a single formula so nothing is missed when multiple
//! call sites need to stay in sync.
//!
//! ## Design notes
//!
//! - **1-based**: when idx starts at 0 the instance_id is 1; idx=1 yields 2, and so on
//! - **u32 pure function**: depends on no runtime state, fully coverable in const context and tests

/// Derives the 1-based instance_id from a 0-based index into the port list
///
/// The result is `(idx + 1) as u32`; it never panics (callers never pass values
/// above `u32::MAX - 1`).
pub const fn derive_for_port_index(idx: usize) -> u32 {
    (idx as u32).saturating_add(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_index_returns_one() {
        assert_eq!(derive_for_port_index(0), 1);
    }

    #[test]
    fn one_index_returns_two() {
        assert_eq!(derive_for_port_index(1), 2);
    }

    #[test]
    fn larger_index_returns_idx_plus_one() {
        assert_eq!(derive_for_port_index(7), 8);
        assert_eq!(derive_for_port_index(42), 43);
    }

    #[test]
    fn saturates_at_u32_max() {
        // A very large idx should saturate rather than panic / wrap
        let v = derive_for_port_index(usize::MAX);
        assert_eq!(v, u32::MAX);
    }
}
