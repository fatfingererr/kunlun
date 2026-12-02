//! Public interface for FNV-1a 32-bit hashing and shard assignment.
//!
//! The implementation lives in [`crate::calc::shard`]; this module re-exports it.
//!
//! `RedundantChannel` uses this to map `full_account` to a fixed shard in a sharded topology.
//! The same key always maps to the same shard, preserving order within an account.

pub use crate::calc::shard::{fnv1a_32, shard_for};

#[cfg(test)]
pub(crate) use crate::calc::shard::FNV_OFFSET_BASIS;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fnv1a_known_vector_empty() {
        // FNV-1a should return the offset basis for an empty input.
        assert_eq!(fnv1a_32(b""), FNV_OFFSET_BASIS);
    }

    #[test]
    fn test_fnv1a_known_vector_foobar() {
        // The standard FNV-1a 32-bit reference value for "foobar" is 0xbf9cf968.
        assert_eq!(fnv1a_32(b"foobar"), 0xbf9c_f968);
    }

    #[test]
    fn test_shard_for_deterministic() {
        let key = "F227325013-1234567";
        let first = shard_for(key, 4);
        for _ in 0..100 {
            assert_eq!(shard_for(key, 4), first);
        }
    }

    #[test]
    fn test_shard_for_empty_string_stable() {
        let s = shard_for("", 4);
        assert!(s < 4);
        assert_eq!(s, shard_for("", 4));
    }

    #[test]
    fn test_shard_for_zero_shards_returns_zero() {
        assert_eq!(shard_for("anything", 0), 0);
    }

    #[test]
    fn test_shard_for_distribution_4_shards() {
        // Distribution of 1,000 distinct keys over four shards should be roughly even (±10%).
        let mut counts = [0usize; 4];
        for i in 0..1000 {
            let key = format!("F22732{:04}-{:07}", i, i * 31 + 7);
            counts[shard_for(&key, 4)] += 1;
        }
        for c in counts {
            assert!(
                (200..=300).contains(&c),
                "uneven shard distribution: counts={:?}",
                counts
            );
        }
    }
}
