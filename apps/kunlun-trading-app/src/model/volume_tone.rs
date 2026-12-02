//! Volume tone of each bar: its volume against the simple moving average of the last
//! `ma_len` volumes, its own included. Heavy above `heavy` times the average, light below
//! `light` times it, normal otherwise (both comparisons strict, so a volume right at a
//! threshold is normal), and normal while the average is not defined yet (fewer than `ma_len`
//! bars up to this one) or the bar traded nothing. The average is kept as a sliding integer
//! sum: the volume entering the window is added and the one leaving it taken away. Nothing
//! here depends on egui.

/// Settings of the volume tone.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToneParams {
    /// Bars in the moving average (at least 1)
    pub ma_len: usize,
    /// Heavy above this multiple of the average
    pub heavy: f64,
    /// Light below this multiple of the average
    pub light: f64,
}

impl Default for ToneParams {
    /// An average of 89 bars, heavy above 1.618 times it, light below 0.618 times it.
    fn default() -> Self {
        Self {
            ma_len: 89,
            heavy: 1.618,
            light: 0.618,
        }
    }
}

/// Volume of a bar against its average.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Between the thresholds, without an average, or no volume
    Normal,
    /// Above `heavy` times the average
    Heavy,
    /// Below `light` times the average
    Light,
}

/// Tone of every bar of `volumes`; an `ma_len` of 0 counts as 1.
pub fn tones(volumes: &[u64], p: &ToneParams) -> Vec<Tone> {
    let n = p.ma_len.max(1);
    let mut sum: u128 = 0;
    volumes
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            sum += u128::from(v);
            if i >= n {
                sum -= u128::from(volumes[i - n]);
            }
            if v == 0 || i + 1 < n {
                return Tone::Normal;
            }
            let average = sum as f64 / n as f64;
            let v = v as f64;
            if v > p.heavy * average {
                Tone::Heavy
            } else if v < p.light * average {
                Tone::Light
            } else {
                Tone::Normal
            }
        })
        .collect()
}

/// Volume of bar `i` over its average of `ma_len` bars (for the hover line); `None` without an
/// average (fewer than `ma_len` bars up to `i`, or no bar `i`) or with an average of zero.
pub fn ratio(volumes: &[u64], i: usize, ma_len: usize) -> Option<f64> {
    let n = ma_len.max(1);
    if i >= volumes.len() || i + 1 < n {
        return None;
    }
    let sum: u128 = volumes[i + 1 - n..=i].iter().map(|&v| u128::from(v)).sum();
    (sum > 0).then(|| volumes[i] as f64 / (sum as f64 / n as f64))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(ma_len: usize, heavy: f64, light: f64) -> ToneParams {
        ToneParams { ma_len, heavy, light }
    }

    #[test]
    fn volumes_are_heavy_light_or_normal_against_their_average() {
        let v = [100, 100, 100, 400, 50, 100, 0];
        // No average for bars 0 and 1; averages 100, 200, 183.33, 183.33; bar 6 traded nothing.
        assert_eq!(
            tones(&v, &p(3, 1.5, 0.5)),
            vec![
                Tone::Normal,
                Tone::Normal,
                Tone::Normal,
                Tone::Heavy,
                Tone::Light,
                Tone::Normal,
                Tone::Normal
            ]
        );
        assert_eq!(ratio(&v, 3, 3), Some(2.0));
        assert_eq!(ratio(&v, 1, 3), None, "no average yet");
        assert_eq!(ratio(&v, 7, 3), None, "no such bar");
        assert_eq!(ratio(&v, 6, 3), Some(0.0));
    }

    #[test]
    fn a_volume_right_at_a_threshold_is_normal() {
        // Average 200, heavy threshold 300.
        assert_eq!(tones(&[100, 300], &p(2, 1.5, 0.5)), vec![Tone::Normal, Tone::Normal]);
        // Average 200, light threshold 100.
        assert_eq!(tones(&[300, 100], &p(2, 1.5, 0.5)), vec![Tone::Normal, Tone::Normal]);
        assert_eq!(tones(&[300, 99], &p(2, 1.5, 0.5)), vec![Tone::Normal, Tone::Light]);
        assert_eq!(ratio(&[100, 300], 1, 2), Some(1.5));
    }

    #[test]
    fn an_average_of_zero_has_no_ratio() {
        assert_eq!(ratio(&[0, 0, 0], 2, 2), None);
        assert_eq!(tones(&[0, 0, 0], &p(2, 1.5, 0.5)), vec![Tone::Normal; 3]);
    }

    #[test]
    fn an_average_of_one_bar_is_the_bar_itself() {
        let v = [5, 0, 7, 1_000_000];
        assert_eq!(tones(&v, &p(1, 1.618, 0.618)), vec![Tone::Normal; 4]);
        assert_eq!(tones(&v, &p(0, 1.618, 0.618)), vec![Tone::Normal; 4], "0 counts as 1");
        assert_eq!(ratio(&v, 2, 1), Some(1.0));
    }

    #[test]
    fn the_sliding_sum_matches_summing_each_window() {
        let v = [3u64, 40, 0, 12, 7, 90, 1, 1, 55, 20, 0, 8, 300, 4, 6];
        for n in 1..=6 {
            let params = p(n, 1.618, 0.618);
            let slid = tones(&v, &params);
            for (i, tone) in slid.iter().enumerate() {
                let expected = if i + 1 < n || v[i] == 0 {
                    Tone::Normal
                } else {
                    let average = v[i + 1 - n..=i].iter().sum::<u64>() as f64 / n as f64;
                    if v[i] as f64 > params.heavy * average {
                        Tone::Heavy
                    } else if (v[i] as f64) < params.light * average {
                        Tone::Light
                    } else {
                        Tone::Normal
                    }
                };
                assert_eq!(*tone, expected, "bar {i} with an average of {n}");
            }
        }
        assert_eq!(ToneParams::default(), p(89, 1.618, 0.618));
    }
}
