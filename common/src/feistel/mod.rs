//! Feistel format-preserving permutation over `[0, n)` for `n` up to `2^127`.
//!
//! [`FeistelFpe`] builds a keyed bijection on `[0, domain_size)`, where `domain_size` is the
//! smallest power of two that is at least `n`, and narrows it to `[0, n)` by cycle walking:
//! encryption is applied repeatedly until the output falls inside `[0, n)`. The result is a
//! stateless, reversible permutation of the business range, used by [`crate::clordid`] to turn
//! sequential IDs into fixed-width tokens.
//!
//! - Round function: Blake3 keyed hash ([`key_schedule::round_function`]).
//! - Rounds: fixed at [`ROUNDS`].
//! - Round keys: derived from a caller-supplied 32-byte master key and a domain tag carrying
//!   `n`, the domain width, the round count, and a `day_salt`, so each
//!   `(master key, n, day_salt)` triple yields an independent permutation.
//!
//! Without the master key the outputs can be neither predicted nor inverted. The key never
//! appears in debug output.

pub mod fpe;
pub mod key_schedule;

#[cfg(test)]
mod tests;

pub use fpe::{FeistelFpe, FpeError};
pub use key_schedule::{MASTER_KEY_LEN, ROUNDS};
