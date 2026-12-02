//! Feistel format-preserving permutation over `[0, n)`.
//!
//! # Invariants
//!
//! - **Bijection**: for fixed `(master key, n, day_salt)`, [`FeistelFpe::encrypt`] permutes
//!   `[0, domain_size)` and [`FeistelFpe::fpe_encrypt`] permutes `[0, n)` through cycle walking.
//! - **Reversible**: `decrypt(encrypt(i)) == i` and `fpe_decrypt(fpe_encrypt(x)) == x`.
//! - **Stateless**: no counter or checkpoint; the same parameters give the same permutation in
//!   every process.
//!
//! Each half of the Feistel network holds at most 64 bits, so the round function runs on `u64`
//! even though the domain may exceed 64 bits (a domain of `62^11` values is 66 bits wide).

use super::key_schedule::{derive_round_keys, round_function, MASTER_KEY_LEN, ROUNDS};

/// Largest supported domain width: `domain_size <= 2^127`.
const MAX_DOMAIN_BITS: u8 = 127;

/// Sanity bound on cycle-walking steps. The expected number of steps is `domain_size / n`
/// (about 1.42 for `n = 62^11`); the bound only guards against an endless loop from a defect
/// and is checked in debug builds.
const FPE_WALKS_SANITY_LIMIT: u32 = 64;

/// Construction error of a [`FeistelFpe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FpeError {
    /// `n` is zero.
    #[error("empty domain")]
    EmptyDomain,
    /// `n` exceeds the largest supported domain.
    #[error("domain too large: n={0}")]
    DomainTooLarge(u128),
}

/// Keyed format-preserving permutation of `[0, n)`.
///
/// `domain_size` is the smallest power of two not below `n`; `domain_bits` is its base-2 logarithm.
#[derive(Clone)]
pub struct FeistelFpe {
    n: u128,
    domain_bits: u8,
    domain_size: u128,
    left_bits: u8,
    right_bits: u8,
    day_salt: u64,
    round_keys: [[u8; 32]; ROUNDS as usize],
}

impl FeistelFpe {
    /// Builds the permutation of `[0, n)` under `master_key`, salted with `day_salt`.
    ///
    /// Different master keys or `day_salt` values (typically a `YYYYMMDD` trading day) derive
    /// unrelated round keys and therefore unrelated permutations; the same pair always
    /// reproduces the same one.
    pub fn new(n: u128, master_key: &[u8; MASTER_KEY_LEN], day_salt: u64) -> Result<Self, FpeError> {
        if n == 0 {
            return Err(FpeError::EmptyDomain);
        }
        let domain_bits: u8 = if n <= 1 {
            1
        } else {
            let p = next_power_of_two_u128(n).ok_or(FpeError::DomainTooLarge(n))?;
            p.trailing_zeros() as u8
        };
        if domain_bits > MAX_DOMAIN_BITS {
            return Err(FpeError::DomainTooLarge(n));
        }
        let domain_size: u128 = 1u128 << domain_bits;
        let left_bits = domain_bits / 2;
        let right_bits = domain_bits - left_bits;

        // Domain tag layout:
        //   [0]      = b'U'             tag format marker
        //   [1..17]  = n (LE, 16 bytes) business domain size
        //   [17]     = domain_bits
        //   [18]     = ROUNDS           a different round count never reuses round keys
        //   [19..27] = day_salt (LE)    trading-day component
        let mut domain_tag = [0u8; 1 + 16 + 1 + 1 + 8];
        domain_tag[0] = b'U';
        domain_tag[1..17].copy_from_slice(&n.to_le_bytes());
        domain_tag[17] = domain_bits;
        domain_tag[18] = ROUNDS;
        domain_tag[19..27].copy_from_slice(&day_salt.to_le_bytes());
        let round_keys = derive_round_keys(master_key, &domain_tag);

        Ok(Self {
            n,
            domain_bits,
            domain_size,
            left_bits,
            right_bits,
            day_salt,
            round_keys,
        })
    }

    /// Business domain size; [`FeistelFpe::fpe_encrypt`] outputs fall in `[0, n)`.
    #[inline]
    pub fn n(&self) -> u128 {
        self.n
    }

    /// Width of the internal domain in bits.
    #[inline]
    pub fn domain_bits(&self) -> u8 {
        self.domain_bits
    }

    /// Size of the internal domain (a power of two).
    #[inline]
    pub fn domain_size(&self) -> u128 {
        self.domain_size
    }

    /// Salt mixed into the round keys.
    #[inline]
    pub fn day_salt(&self) -> u64 {
        self.day_salt
    }

    /// One pass of the Feistel network over `[0, domain_size)`, without cycle walking; the
    /// output may be `>= n`. Use [`FeistelFpe::fpe_encrypt`] for outputs inside `[0, n)`.
    ///
    /// # Panics
    /// When `value >= domain_size`.
    pub fn encrypt(&self, value: u128) -> u128 {
        assert!(
            value < self.domain_size,
            "value {value} >= domain_size {}",
            self.domain_size
        );
        let mut left: u64 = (value >> self.right_bits) as u64;
        let mut right: u64 = (value & mask(self.right_bits)) as u64;
        let mut left_bits = self.left_bits;
        let mut right_bits = self.right_bits;
        for key in &self.round_keys {
            // The round output is as wide as the current left half, which becomes the next right half.
            let f_out = round_function(right, key, left_bits);
            let new_right = left ^ f_out;
            left = right;
            right = new_right;
            std::mem::swap(&mut left_bits, &mut right_bits);
        }
        ((left as u128) << right_bits) | (right as u128)
    }

    /// Inverse of [`FeistelFpe::encrypt`].
    ///
    /// # Panics
    /// When `value >= domain_size`.
    pub fn decrypt(&self, value: u128) -> u128 {
        assert!(
            value < self.domain_size,
            "value {value} >= domain_size {}",
            self.domain_size
        );
        // After ROUNDS swaps the half widths equal the initial ones for an even round count.
        let mut left_bits = self.left_bits;
        let mut right_bits = self.right_bits;
        if ROUNDS % 2 == 1 {
            std::mem::swap(&mut left_bits, &mut right_bits);
        }
        let mut left: u64 = (value >> right_bits) as u64;
        let mut right: u64 = (value & mask(right_bits)) as u64;
        for (r, key) in self.round_keys.iter().enumerate().rev() {
            let old_right = left;
            // Round r of the forward pass produced as many bits as its left half held.
            let f_out_bits = if r % 2 == 0 { self.left_bits } else { self.right_bits };
            let f_out = round_function(old_right, key, f_out_bits);
            left = right ^ f_out;
            right = old_right;
            std::mem::swap(&mut left_bits, &mut right_bits);
        }
        ((left as u128) << self.right_bits) | (right as u128)
    }

    /// Format-preserving encryption: applies [`FeistelFpe::encrypt`] until the output is below `n`.
    ///
    /// For `x` in `[0, n)` the output `y` is in `[0, n)` and `fpe_decrypt(y) == x`.
    pub fn fpe_encrypt(&self, x: u128) -> u128 {
        debug_assert!(x < self.n, "x {x} must be < n {}", self.n);
        let mut y = x;
        let mut walks: u32 = 0;
        loop {
            y = self.encrypt(y);
            if y < self.n {
                return y;
            }
            walks += 1;
            debug_assert!(
                walks < FPE_WALKS_SANITY_LIMIT,
                "fpe_encrypt walks exceeded the sanity limit (input={x})"
            );
        }
    }

    /// Inverse of [`FeistelFpe::fpe_encrypt`]: applies [`FeistelFpe::decrypt`] until the output is below `n`.
    pub fn fpe_decrypt(&self, y: u128) -> u128 {
        debug_assert!(y < self.n, "y {y} must be < n {}", self.n);
        let mut x = y;
        let mut walks: u32 = 0;
        loop {
            x = self.decrypt(x);
            if x < self.n {
                return x;
            }
            walks += 1;
            debug_assert!(
                walks < FPE_WALKS_SANITY_LIMIT,
                "fpe_decrypt walks exceeded the sanity limit (input={y})"
            );
        }
    }
}

impl std::fmt::Debug for FeistelFpe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Round keys stay out of debug output.
        f.debug_struct("FeistelFpe")
            .field("n", &self.n)
            .field("domain_bits", &self.domain_bits)
            .field("day_salt", &self.day_salt)
            .finish_non_exhaustive()
    }
}

#[inline]
fn mask(bits: u8) -> u128 {
    match bits {
        0 => 0,
        128.. => u128::MAX,
        b => (1u128 << b) - 1,
    }
}

/// Smallest power of two not below `n`; `None` on overflow.
#[inline]
fn next_power_of_two_u128(n: u128) -> Option<u128> {
    if n <= 1 {
        return Some(1);
    }
    let bits = 128 - (n - 1).leading_zeros();
    if bits >= 128 {
        None
    } else {
        Some(1u128 << bits)
    }
}
