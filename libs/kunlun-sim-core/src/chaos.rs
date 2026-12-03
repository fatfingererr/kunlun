//! Chaos mode: randomly decides the outcome of each new order by weight, making it easy
//! to exercise every upstream branch in a test environment.
//!
//! Three outcomes:
//!
//! | Outcome | Report |
//! |---|---|
//! | [`Outcome::Reject`] | 150=8 / 39=8 |
//! | [`Outcome::NewOnly`] | 150=0 / 39=0, then rests without filling (waiting for cancel or expiry) |
//! | [`Outcome::NewAndFilled`] | after 150=0, fills according to the fill rules (may be partial) |
//!
//! Weights do not need to sum to 100; the actual probability is `weight / (sum of all
//! three)`. The random source is a [`StdRng`] initialized with `seed`, and the engine
//! actor samples once per command in order, so the same seed and the same command
//! sequence always produce the same sequence of outcomes.

use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use serde::Deserialize;

/// Chaos mode settings (`[engine.<market>.chaos]`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChaosConfig {
    /// Whether enabled; when disabled, every new order follows the normal fill rules
    pub enabled: bool,
    /// Random seed; the same seed and command order produce the same outcomes
    pub seed: u64,
    /// Weight for rejecting a new order
    pub reject_weight: u32,
    /// Weight for acknowledging a new order without filling it
    pub new_only_weight: u32,
    /// Weight for acknowledging and filling a new order
    pub new_and_filled_weight: u32,
}

impl Default for ChaosConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            seed: 0,
            reject_weight: 30,
            new_only_weight: 30,
            new_and_filled_weight: 40,
        }
    }
}

/// Outcome of a new order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Outcome {
    /// Reject
    Reject,
    /// Acknowledged but rests without filling
    NewOnly,
    /// Acknowledged and filled according to the fill rules
    NewAndFilled,
}

/// Outcome sampler; used only inside the engine actor (single-threaded).
#[derive(Debug)]
pub struct ChaosRoller {
    cfg: ChaosConfig,
    rng: StdRng,
    total: u64,
}

impl ChaosRoller {
    /// Create from a config; the seed is taken from `cfg.seed`.
    pub fn new(cfg: ChaosConfig) -> Self {
        let total =
            u64::from(cfg.reject_weight) + u64::from(cfg.new_only_weight) + u64::from(cfg.new_and_filled_weight);
        let rng = StdRng::seed_from_u64(cfg.seed);
        Self { cfg, rng, total }
    }

    /// Whether chaos mode is enabled.
    pub fn enabled(&self) -> bool {
        self.cfg.enabled
    }

    /// Roll one outcome; when disabled or when all weights are 0, always returns
    /// [`Outcome::NewAndFilled`] without consuming randomness.
    pub fn roll(&mut self) -> Outcome {
        if !self.cfg.enabled || self.total == 0 {
            return Outcome::NewAndFilled;
        }
        let x = self.rng.random_range(0..self.total);
        let reject = u64::from(self.cfg.reject_weight);
        let new_only = u64::from(self.cfg.new_only_weight);
        if x < reject {
            Outcome::Reject
        } else if x < reject + new_only {
            Outcome::NewOnly
        } else {
            Outcome::NewAndFilled
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(seed: u64) -> ChaosConfig {
        ChaosConfig {
            enabled: true,
            seed,
            ..ChaosConfig::default()
        }
    }

    #[test]
    fn same_seed_same_sequence() {
        let mut a = ChaosRoller::new(cfg(7));
        let mut b = ChaosRoller::new(cfg(7));
        let sa: Vec<Outcome> = (0..200).map(|_| a.roll()).collect();
        let sb: Vec<Outcome> = (0..200).map(|_| b.roll()).collect();
        assert_eq!(sa, sb);
        assert!(sa.contains(&Outcome::Reject));
        assert!(sa.contains(&Outcome::NewOnly));
        assert!(sa.contains(&Outcome::NewAndFilled));
    }

    #[test]
    fn different_seed_differs() {
        let mut a = ChaosRoller::new(cfg(1));
        let mut b = ChaosRoller::new(cfg(2));
        let sa: Vec<Outcome> = (0..64).map(|_| a.roll()).collect();
        let sb: Vec<Outcome> = (0..64).map(|_| b.roll()).collect();
        assert_ne!(sa, sb);
    }

    #[test]
    fn disabled_or_zero_weight_always_fills() {
        let mut off = ChaosRoller::new(ChaosConfig::default());
        assert!((0..50).all(|_| off.roll() == Outcome::NewAndFilled));
        let mut zero = ChaosRoller::new(ChaosConfig {
            enabled: true,
            reject_weight: 0,
            new_only_weight: 0,
            new_and_filled_weight: 0,
            ..ChaosConfig::default()
        });
        assert!((0..50).all(|_| zero.roll() == Outcome::NewAndFilled));
    }

    #[test]
    fn single_weight_is_deterministic() {
        let mut r = ChaosRoller::new(ChaosConfig {
            enabled: true,
            reject_weight: 1,
            new_only_weight: 0,
            new_and_filled_weight: 0,
            ..ChaosConfig::default()
        });
        assert!((0..20).all(|_| r.roll() == Outcome::Reject));
    }
}
