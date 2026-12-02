//! FNV-1a 32-bit hash and shard assignment.
//!
//! Used by `RedundantChannel` to map `full_account` to a fixed shard in a sharded topology.
//! The same key always lands on the same shard, ensuring order preservation within an account.

use std::num::NonZeroUsize;

use crate::calc::bounds::rem_nz_usize;

/// FNV-1a 32 bit offset basis
pub(crate) const FNV_OFFSET_BASIS: u32 = 0x811c_9dc5;
/// FNV-1a 32 bit prime
pub(crate) const FNV_PRIME: u32 = 0x0100_0193;

/// Computes the FNV-1a 32-bit hash of a byte slice.
///
/// This function is pure and consistent cross-platform, with no dependence on hardware
/// instructions. The multiplication deliberately uses `wrapping_mul` -- discarding the high bits
/// is the definition of the FNV algorithm itself, not an overflow accident.
#[inline]
pub fn fnv1a_32(bytes: &[u8]) -> u32 {
    let mut hash: u32 = FNV_OFFSET_BASIS;
    for &b in bytes {
        hash ^= b as u32;
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// Given a key and the total shard count, returns the shard index.
///
/// `shards == 0` is treated as invalid input and returns 0 (the caller should not pass 0). An
/// empty-string key aligns to the FNV-1a initial value and always lands on the same
/// deterministic shard.
///
/// The remainder's divisor is first narrowed into a [`NonZeroUsize`] before being handed to
/// [`rem_nz_usize`]: a shard count of 0 is a configuration problem and must not manifest as a
/// divide-by-zero panic.
#[inline]
pub fn shard_for(full_account: &str, shards: usize) -> usize {
    let Some(modulus) = NonZeroUsize::new(shards) else {
        return 0;
    };
    rem_nz_usize(fnv1a_32(full_account.as_bytes()) as usize, modulus)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a_matches_the_reference_vectors() {
        // Empty input returns the offset basis, the definitional starting point of FNV-1a.
        assert_eq!(fnv1a_32(b""), FNV_OFFSET_BASIS);
        // Standard reference value for FNV-1a 32-bit; any reimplementation must produce
        // the same number.
        assert_eq!(fnv1a_32(b"foobar"), 0xbf9c_f968);
        // A one-byte difference in adjacent keys must spread apart, or accounts from the same
        // firm would pile onto one shard.
        assert_ne!(fnv1a_32(b"abc"), fnv1a_32(b"abd"));
    }

    #[test]
    fn shard_for_zero_shards_is_zero_not_panic() {
        assert_eq!(shard_for("1234567890", 0), 0);
    }

    #[test]
    fn shard_for_is_within_bounds_and_stable() {
        for shards in [1usize, 2, 3, 7, 16, 64] {
            for key in ["", "1234567", "9876543210", "TEST-ACCOUNT"] {
                let s = shard_for(key, shards);
                assert!(s < shards, "key={key} shards={shards} s={s}");
                assert_eq!(s, shard_for(key, shards));
            }
        }
    }
}

#[cfg(test)]
mod props {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        /// With a positive shard count, the assignment always lands within the legal index range.
        #[test]
        fn shard_is_always_within_bounds(
            key in "[A-Za-z0-9-]{0,24}",
            shards in 1usize..=256
        ) {
            prop_assert!(shard_for(&key, shards) < shards);
        }

        /// The same key and count always yield the same shard -- order preservation within an
        /// account relies on this.
        #[test]
        fn shard_is_deterministic(key in "[A-Za-z0-9-]{0,24}", shards in 1usize..=256) {
            prop_assert_eq!(shard_for(&key, shards), shard_for(&key, shards));
        }

        /// A zero shard count is a configuration error; return zero instead of dividing by zero.
        #[test]
        fn zero_shards_is_zero_not_panic(key in "[A-Za-z0-9-]{0,24}") {
            prop_assert_eq!(shard_for(&key, 0), 0);
        }

        /// The hash is pure and platform independent: identical inputs produce identical outputs.
        #[test]
        fn hash_is_deterministic(bytes in prop::collection::vec(any::<u8>(), 0..64)) {
            prop_assert_eq!(fnv1a_32(&bytes), fnv1a_32(&bytes));
        }
    }
}
