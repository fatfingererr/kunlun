//! Feistel FPE invariants: bijection, reversibility, bounded cycle walking, salt separation.

use std::collections::HashSet;

use rand::{RngExt, SeedableRng};

use super::fpe::{FeistelFpe, FpeError};

const N_62_11: u128 = 52_036_560_683_837_093_888;

/// Fixed test key.
const KEY: [u8; 32] = [0x5a; 32];

fn fpe(n: u128, day_salt: u64) -> FeistelFpe {
    FeistelFpe::new(n, &KEY, day_salt).unwrap()
}

/// Cycle-walking steps needed for `x` (the first successful pass is not counted).
fn walks_of(f: &FeistelFpe, x: u128) -> (u128, u32) {
    let mut y = x;
    let mut walks = 0u32;
    loop {
        y = f.encrypt(y);
        if y < f.n() {
            return (y, walks);
        }
        walks += 1;
    }
}

#[test]
fn domain_of_62_pow_11_is_66_bits() {
    assert_eq!(62u128.pow(11), N_62_11);
    let f = fpe(N_62_11, 20_260_105);
    assert_eq!(f.n(), N_62_11);
    assert_eq!(f.domain_bits(), 66);
    assert_eq!(f.domain_size(), 1u128 << 66);
}

#[test]
fn inverse_on_edge_values() {
    let f = fpe(N_62_11, 20_260_105);
    let probes = [
        0,
        1,
        2,
        7,
        255,
        u64::MAX as u128,
        i64::MAX as u128,
        N_62_11 / 4,
        N_62_11 / 2,
        N_62_11 - 2,
        N_62_11 - 1,
        62u128.pow(5),
    ];
    for x in probes {
        let y = f.fpe_encrypt(x);
        assert!(y < N_62_11, "output {y} must be < n at x={x}");
        assert_eq!(f.fpe_decrypt(y), x, "fpe_decrypt(fpe_encrypt({x}))");
    }
    for v in [0, 1, (1u128 << 66) - 1] {
        assert_eq!(f.decrypt(f.encrypt(v)), v);
    }
}

#[test]
fn small_domain_is_an_exhaustive_bijection() {
    let n: u128 = 999;
    let f = fpe(n, 20_260_105);
    let f2 = fpe(n, 20_260_105);
    let mut seen = HashSet::with_capacity(n as usize);
    for x in 0..n {
        let y = f.fpe_encrypt(x);
        assert_eq!(y, f2.fpe_encrypt(x), "reproducibility at x={x}");
        assert!(y < n, "y {y} out of range at x={x}");
        assert!(seen.insert(y), "duplicate output {y} at x={x}");
        assert_eq!(f.fpe_decrypt(y), x, "decrypt mismatch at x={x}");
    }
    assert_eq!(seen.len() as u128, n);
}

#[test]
fn internal_permutation_is_exhaustive_on_a_power_of_two() {
    let f = fpe(1 << 14, 7);
    assert_eq!(f.domain_size(), 1 << 14);
    let mut seen = HashSet::new();
    for v in 0..f.domain_size() {
        let e = f.encrypt(v);
        assert!(seen.insert(e));
        assert_eq!(f.decrypt(e), v);
    }
}

#[test]
fn cycle_walks_stay_bounded() {
    let mut rng = rand::rngs::StdRng::seed_from_u64(0xC10D1D);
    let f = fpe(N_62_11, 20_260_105);
    let iters: u64 = 20_000;
    let mut sum_walks: u64 = 0;
    let mut max_walks: u32 = 0;
    for _ in 0..iters {
        let r: u128 = ((rng.random::<u64>() as u128) << 64) | (rng.random::<u64>() as u128);
        let (y, walks) = walks_of(&f, r % N_62_11);
        assert!(y < N_62_11);
        sum_walks += u64::from(walks);
        max_walks = max_walks.max(walks);
    }
    let avg = sum_walks as f64 / iters as f64;
    // The expected average is domain_size / n - 1, about 0.42.
    assert!(avg < 1.0, "average walks {avg}");
    assert!(max_walks < 64, "max walks {max_walks}");
}

#[test]
fn consecutive_inputs_have_no_visible_pattern() {
    let f = fpe(N_62_11, 20_260_105);
    assert_ne!(f.fpe_encrypt(0), 0);
    let outputs: Vec<i128> = (0..100u128).map(|x| f.fpe_encrypt(x) as i128).collect();
    let diffs: HashSet<i128> = outputs.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
    assert!(
        diffs.len() > 80,
        "differences between consecutive outputs too uniform: {}",
        diffs.len()
    );
}

#[test]
fn day_salt_changes_the_permutation() {
    let a = fpe(N_62_11, 20_260_105);
    let b = fpe(N_62_11, 20_260_106);
    let differing = (0..200u128).filter(|&x| a.fpe_encrypt(x) != b.fpe_encrypt(x)).count();
    assert!(
        differing > 180,
        "different salts must reorder most inputs ({differing} / 200)"
    );
}

#[test]
fn master_key_changes_the_permutation() {
    let a = fpe(N_62_11, 20_260_105);
    let mut other = KEY;
    other[31] ^= 1;
    let b = FeistelFpe::new(N_62_11, &other, 20_260_105).unwrap();
    let differing = (0..200u128).filter(|&x| a.fpe_encrypt(x) != b.fpe_encrypt(x)).count();
    assert!(
        differing > 180,
        "a one-bit key change must reorder most inputs ({differing} / 200)"
    );
}

#[test]
fn invalid_parameters_are_errors() {
    assert_eq!(FeistelFpe::new(0, &KEY, 0).unwrap_err(), FpeError::EmptyDomain);
    assert_eq!(
        FeistelFpe::new(u128::MAX, &KEY, 0).unwrap_err(),
        FpeError::DomainTooLarge(u128::MAX)
    );
    assert!(FeistelFpe::new(1u128 << 127, &KEY, 0).is_ok());
}

#[test]
fn debug_output_hides_round_keys() {
    let text = format!("{:?}", fpe(999, 1));
    assert!(text.contains("FeistelFpe") && text.contains("day_salt: 1"), "{text}");
    assert!(!text.contains("round_keys"), "{text}");
}
