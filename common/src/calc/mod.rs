#![deny(clippy::arithmetic_side_effects)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Pure arithmetic core: sequence numbers, shard hashing, backoff formulas, time windows,
//! range arithmetic, FIX framing, and checksums.
//!
//! This module collects computations that "touch no IO, no clock, no state". When the same rule
//! is used by multiple services it is centralized here, avoiding two implementations that drift
//! apart.
//!
//! # Module conventions
//!
//! | # | Rule | Rationale |
//! |---|---|---|
//! | R1 | No `async`, no tokio | Only pure functions are reproducible |
//! | R2 | No IO, no clock reads; pass time in as a parameter | Same as above |
//! | R3 | No floating point | Avoids directionally inconsistent rounding |
//! | R4 | No `panic!`/`unwrap()`/`expect()`; all errors are returned as `Result` | Callers never crash on boundary values |
//! | R5 | No third-party crate dependencies | Keeps the code portable and auditable |
//! | R6 | All arithmetic is explicit (`checked_*`/`saturating_*`/`wrapping_*`) | Bare `+ - *` is the common root of overflow bugs |
//! | R7 | Preconditions are expressed via types or `Result`, not just written in comments | Comment-level contracts get violated unnoticed |
//!
//! The rules apply to code compiled into binaries; `#[cfg(test)]` blocks may use proptest for
//! property testing.

/// Backoff formulas (pure functions; the stateful backoffer lives in [`crate::backoff`]).
pub mod backoff;
/// `checked_*` wrappers, integer ceiling division, range and offset arithmetic.
pub mod bounds;
/// Checksums: FIX checksum.
pub mod checksum;
/// FIX packet framing: SOH locating, BodyLength parsing, CheckSum extraction.
pub mod framing;
/// Sequence-number arithmetic: gap detection, wrap determination, range size.
pub mod seq;
/// FNV-1a 32-bit hashing and shard assignment.
pub mod shard;
/// Time-window alignment and retry-after computation.
pub mod window;
