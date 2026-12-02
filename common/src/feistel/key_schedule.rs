//! Round-key derivation and the round function, both built on the Blake3 keyed hash.
//!
//! [`derive_round_keys`] expands a 32-byte master key and a domain tag into [`ROUNDS`] round
//! keys of 32 bytes each. Identical inputs always derive identical round keys, so a permutation
//! is fully reproducible from its `(master key, n, day_salt)` parameters after a restart. Mixing the
//! domain tag into the derivation keeps permutations over different domains or trading days
//! unrelated even though they share a master key.

/// Number of Feistel rounds.
///
/// Fixed at 8: with a 256-bit Blake3 output per round this gives full diffusion across both
/// halves. It is a constant rather than a setting so one domain never runs under two
/// incompatible permutations.
pub const ROUNDS: u8 = 8;

/// Master key length in bytes.
pub const MASTER_KEY_LEN: usize = 32;

/// Context prefix hashed ahead of the domain tag during round-key derivation.
const ROUND_KEY_CONTEXT: &[u8] = b"kunlun-feistel-fpe-v1/round-keys/";

/// Derives [`ROUNDS`] round keys from `master_key` and `domain_tag`.
pub fn derive_round_keys(master_key: &[u8; MASTER_KEY_LEN], domain_tag: &[u8]) -> [[u8; 32]; ROUNDS as usize] {
    let mut out = [[0u8; 32]; ROUNDS as usize];
    let mut hasher = blake3::Hasher::new_keyed(master_key);
    hasher.update(ROUND_KEY_CONTEXT);
    hasher.update(domain_tag);
    let mut xof = hasher.finalize_xof();
    for slot in out.iter_mut() {
        xof.fill(slot);
    }
    out
}

/// Round function: Blake3 keyed hash of `half` under `round_key`, keeping the low `out_bits` bits.
///
/// A single flipped input bit changes every output bit with probability one half. `out_bits`
/// ranges over `0..=64`; a domain of up to 128 bits splits into halves of at most 64 bits.
#[inline]
pub fn round_function(half: u64, round_key: &[u8; 32], out_bits: u8) -> u64 {
    debug_assert!(out_bits <= 64, "out_bits must be <= 64, got {out_bits}");
    let mut hasher = blake3::Hasher::new_keyed(round_key);
    hasher.update(&half.to_le_bytes());
    let mut buf = [0u8; 8];
    hasher.finalize_xof().fill(&mut buf);
    let raw = u64::from_le_bytes(buf);
    match out_bits {
        0 => 0,
        64.. => raw,
        bits => raw & ((1u64 << bits) - 1),
    }
}
