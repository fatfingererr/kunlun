//! The three entries and the exit of the volume-profile method, found in a symbol's bars. The
//! character's skill is to judge them; the program only finds the bar on which one holds and lists it
//! in the prompt, with no price to stop or take profit at. Pure.
//!
//! The last completed segment's value area is `[L1, H1]` with its point of control `P1`; the segment
//! still forming has `P0`, `H0` and `L0`.
//!
//! | rule | holds on the last completed bar when |
//! |---|---|
//! | R1 | the bar before the previous one closed below `L1` and the previous bar and this one closed back inside `[L1, H1]`, neither on light volume |
//! | R2 | the previous bar closed above `H1` on heavy volume and this bar closed above `H1` too |
//! | R3 | `P0 > P1`, the previous bar closed within one row of `P1` on light volume and this bar closed above `P1` |
//! | R4 | (held) the previous bar closed above `H1` on light volume and this bar closed below `H1` |

use kunlun_client::{BarItem, Price};
use kunlun_trading_app::model::chart::ChartIndicators;
use kunlun_trading_app::model::volume_tone::{ratio, Tone};

use super::messages::price_text;

/// One of the rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Rule {
    /// The close comes back into the value area
    R1,
    /// The close breaks out of the value area on heavy volume
    R2,
    /// The point of control is tested on light volume
    R3,
    /// A breakout on light volume fails (an exit)
    R4,
}

impl Rule {
    /// The name the prompt and the block use.
    pub fn name(self) -> &'static str {
        match self {
            Rule::R1 => "R1",
            Rule::R2 => "R2",
            Rule::R3 => "R3",
            Rule::R4 => "R4",
        }
    }

    /// What the rule is called.
    pub fn title(self) -> &'static str {
        match self {
            Rule::R1 => "价值区回归",
            Rule::R2 => "价值区突破",
            Rule::R3 => "POC回测",
            Rule::R4 => "失败突破",
        }
    }
}

/// A rule that holds.
#[derive(Debug, Clone, PartialEq)]
pub struct Signal {
    /// Which rule
    pub rule: Rule,
    /// The symbol
    pub symbol: String,
    /// End of the bar the rule holds on (unix microseconds)
    pub bar_end_us: i64,
    /// The close of that bar, the entry
    pub entry: Price,
    /// Volume of the deciding bar against its average
    pub volume_ratio: Option<f64>,
    /// The line for the prompt
    pub text: String,
}

/// The point of control and the value area of a segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Levels {
    /// Point of control
    pub poc: Price,
    /// Top of the value area
    pub vah: Price,
    /// Bottom of the value area
    pub val: Price,
}

/// What the rules are measured by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignalParams {
    /// Bars of the volume average the ratio is taken against
    pub ma_len: usize,
}

impl Default for SignalParams {
    fn default() -> Self {
        SignalParams { ma_len: 89 }
    }
}

/// What the rules read: the bars, their volume tones and the two segments' levels.
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    /// The bars in ascending time; the newest may still be forming
    pub bars: &'a [BarItem],
    /// The volume tone of each completed bar
    pub tones: &'a [Option<Tone>],
    /// The last completed segment (`P1`, `H1`, `L1`)
    pub l1: Option<Levels>,
    /// The segment still forming (`P0`, `H0`, `L0`)
    pub l0: Option<Levels>,
    /// The height of a row of the profile
    pub row: Option<Price>,
    /// Bars of the volume average
    pub ma_len: usize,
}

fn at_ticks(ticks: i64, scale: u8) -> Option<Price> {
    Price::new(ticks, scale)
}

/// The levels of the last completed segment that has rows (`P1`, `H1`, `L1`) and of the segment still
/// forming (`P0`, `H0`, `L0`).
pub fn levels(ind: &ChartIndicators) -> (Option<Levels>, Option<Levels>) {
    let of = |seg: &kunlun_trading_app::model::volume_profile::Segment| {
        let rows = seg.rows.as_ref()?;
        let (poc, vah, val) = rows.levels_ticks();
        Some(Levels {
            poc: at_ticks(poc, ind.scale)?,
            vah: at_ticks(vah, ind.scale)?,
            val: at_ticks(val, ind.scale)?,
        })
    };
    let one = ind
        .profiles
        .segments
        .iter()
        .rev()
        .find(|s| s.rows.is_some())
        .and_then(of);
    let zero = ind.profiles.developing.as_ref().and_then(of);
    (one, zero)
}

/// The height of a row of the developing segment, or of the last completed one, as a price.
fn row_height(ind: &ChartIndicators) -> Option<Price> {
    let seg = ind
        .profiles
        .developing
        .as_ref()
        .filter(|s| s.rows.is_some())
        .or_else(|| ind.profiles.segments.iter().rev().find(|s| s.rows.is_some()))?;
    let step = seg.rows.as_ref()?.step;
    // The step counts ticks of 10^-scale; a fraction of a tick keeps its hundredths.
    let hundredths = (step * 100.0).round() as i64;
    Price::new(hundredths, ind.scale.checked_add(2)?)
}

/// The signals that hold on the last completed bar of `bars`.
pub fn detect(symbol: &str, bars: &[BarItem], ind: &ChartIndicators, held: bool, p: &SignalParams) -> Vec<Signal> {
    let (l1, l0) = levels(ind);
    detect_in(
        symbol,
        &Input {
            bars,
            tones: &ind.tones,
            l1,
            l0,
            row: row_height(ind),
            ma_len: p.ma_len,
        },
        held,
    )
}

/// `a` against `b` by value.
fn cmp(a: Price, b: Price) -> std::cmp::Ordering {
    a.cmp_value(&b)
}

/// `a` and `b` as integers of the larger of their scales.
fn aligned(a: Price, b: Price) -> Option<(i128, i128, u8)> {
    let scale = a.scale.max(b.scale);
    let up = |p: Price| i128::from(p.mantissa).checked_mul(10i128.checked_pow(u32::from(scale - p.scale))?);
    Some((up(a)?, up(b)?, scale))
}

fn price_of(mantissa: i128, scale: u8) -> Option<Price> {
    Price::new(i64::try_from(mantissa).ok()?, scale)
}

fn tone_at(input: &Input<'_>, i: usize) -> Option<Tone> {
    input.tones.get(i).copied().flatten()
}

/// Whether `close` lies inside `[lo, hi]`.
fn inside(close: Price, lo: Price, hi: Price) -> bool {
    cmp(close, lo).is_ge() && cmp(close, hi).is_le()
}

/// The signals that hold on the last completed bar of `input`; `held` lets the exit rule in.
pub fn detect_in(symbol: &str, input: &Input<'_>, held: bool) -> Vec<Signal> {
    let bars = input.bars;
    let Some(i) = bars.iter().rposition(|b| b.is_final) else {
        return Vec::new();
    };
    let close = |k: usize| bars[k].close;
    let volumes: Vec<u64> = bars.iter().map(|b| b.volume).collect();
    let ratio_at = |k: usize| ratio(&volumes, k, input.ma_len);
    let mut out = Vec::new();
    let mut push = |rule: Rule, k: usize, text: String| {
        out.push(Signal {
            rule,
            symbol: symbol.to_string(),
            bar_end_us: bars[i].bar_end_us,
            entry: close(i),
            volume_ratio: ratio_at(k),
            text,
        });
    };
    let c = price_text(close(i));
    let ratio_text = |k: usize| ratio_at(k).map_or(String::new(), |r| format!("，量比 {r:.1}"));

    if let (Some(l1), true) = (input.l1, i >= 2) {
        // R1: back inside the value area for the second bar, after a close below it.
        let back = inside(close(i - 1), l1.val, l1.vah) && inside(close(i), l1.val, l1.vah);
        let calm = tone_at(input, i - 1) != Some(Tone::Light) && tone_at(input, i) != Some(Tone::Light);
        if cmp(close(i - 2), l1.val).is_lt() && back && calm {
            let text = format!(
                "R1 {symbol}：收盘 {c} 回到价值区 [{}, {}]{}",
                price_text(l1.val),
                price_text(l1.vah),
                ratio_text(i)
            );
            push(Rule::R1, i, text);
        }
        // R2: the bar before closed above the area on heavy volume and this one holds above it.
        if tone_at(input, i - 1) == Some(Tone::Heavy)
            && cmp(close(i - 1), l1.vah).is_gt()
            && cmp(close(i), l1.vah).is_gt()
        {
            let text = format!(
                "R2 {symbol}：收盘 {c} 站上 H₁ {}{}",
                price_text(l1.vah),
                ratio_text(i - 1)
            );
            push(Rule::R2, i - 1, text);
        }
        // R3: the point of control of the developing segment is above the last one's, tested on
        // light volume, and the bar after it closes back above it.
        if let (Some(l0), Some(row)) = (input.l0, input.row) {
            let (lo, hi) = (
                aligned(l1.poc, row).and_then(|(p, r, s)| price_of(p - r, s)),
                aligned(l1.poc, row).and_then(|(p, r, s)| price_of(p + r, s)),
            );
            if let (Some(lo), Some(hi)) = (lo, hi) {
                if cmp(l0.poc, l1.poc).is_gt()
                    && tone_at(input, i - 1) == Some(Tone::Light)
                    && inside(close(i - 1), lo, hi)
                    && cmp(close(i), l1.poc).is_gt()
                {
                    let text = format!(
                        "R3 {symbol}：POC 回测 P₁ {} 后收盘 {c} 站回{}",
                        price_text(l1.poc),
                        ratio_text(i - 1)
                    );
                    push(Rule::R3, i - 1, text);
                }
            }
        }
        // R4: a breakout on light volume that is given back; only for what is held.
        if held
            && tone_at(input, i - 1) == Some(Tone::Light)
            && cmp(close(i - 1), l1.vah).is_gt()
            && cmp(close(i), l1.vah).is_lt()
        {
            let text = format!(
                "R4 {symbol}：冲高 H₁ {} 时缩量，收盘 {c} 已回到 H₁ 之下，持仓宜出场",
                price_text(l1.vah)
            );
            push(Rule::R4, i - 1, text);
        }
    }
    out
}

/// The end of the last completed bar when it closed above the high of the bar before it on heavy
/// volume.
pub fn breakout(bars: &[BarItem], tones: &[Option<Tone>]) -> Option<i64> {
    let i = bars.iter().rposition(|b| b.is_final)?;
    let tone = tones.get(i).copied().flatten()?;
    let before = bars.get(i.checked_sub(1)?)?;
    (tone == Tone::Heavy && cmp(bars[i].close, before.high).is_gt()).then_some(bars[i].bar_end_us)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: i64 = 60_000_000;

    fn px(text: &str) -> Price {
        text.parse().unwrap()
    }

    fn bar(n: i64, close: &str) -> BarItem {
        let c = px(close);
        BarItem {
            bar_end_us: 1_800_000_000_000_000 + n * 5 * MIN,
            open: c,
            high: px(&format!("{}", c.mantissa as f64 / 10f64.powi(i32::from(c.scale)) + 0.5)),
            low: px(&format!("{}", c.mantissa as f64 / 10f64.powi(i32::from(c.scale)) - 0.5)),
            close: c,
            volume: 1000,
            is_final: true,
        }
    }

    fn levels_one() -> Levels {
        Levels {
            poc: px("1515.00"),
            vah: px("1520.00"),
            val: px("1498.00"),
        }
    }

    fn input<'a>(bars: &'a [BarItem], tones: &'a [Option<Tone>], l0: Option<Levels>) -> Input<'a> {
        Input {
            bars,
            tones,
            l1: Some(levels_one()),
            l0,
            row: Some(px("1.00")),
            ma_len: 3,
        }
    }

    fn series(closes: &[&str]) -> Vec<BarItem> {
        closes.iter().enumerate().map(|(n, c)| bar(n as i64, c)).collect()
    }

    fn normal(n: usize) -> Vec<Option<Tone>> {
        vec![Some(Tone::Normal); n]
    }

    fn rules(signals: &[Signal]) -> Vec<Rule> {
        signals.iter().map(|s| s.rule).collect()
    }

    #[test]
    fn signals_r1_golden() {
        let bars = series(&["1510", "1495", "1500", "1505"]);
        let tones = normal(4);
        let found = detect_in("600519", &input(&bars, &tones, None), false);
        assert_eq!(rules(&found), vec![Rule::R1]);
        let s = &found[0];
        assert_eq!(s.entry, px("1505"));
        assert_eq!(s.bar_end_us, bars[3].bar_end_us);
        assert_eq!(
            s.text,
            "R1 600519：收盘 1,505.00 回到价值区 [1,498.00, 1,520.00]，量比 1.0"
        );
        // One bar short: the second bar back inside has not closed yet.
        assert!(detect_in("600519", &input(&bars[..3], &tones[..3], None), false).is_empty());
        // The bar of the run is not back inside.
        let bars2 = series(&["1510", "1495", "1490", "1505"]);
        assert!(detect_in("600519", &input(&bars2, &tones, None), false).is_empty());
        // Light volume on a bar back inside does not count.
        let mut light = normal(4);
        light[2] = Some(Tone::Light);
        assert!(detect_in("600519", &input(&bars, &light, None), false).is_empty());
        // A bar that is still forming is not looked at.
        let mut forming = series(&["1510", "1495", "1500", "1505", "1506"]);
        forming[4].is_final = false;
        assert_eq!(
            rules(&detect_in("600519", &input(&forming, &normal(5), None), false)),
            vec![Rule::R1]
        );
    }

    #[test]
    fn signals_r2_golden() {
        let bars = series(&["1510", "1519", "1522", "1523"]);
        let mut tones = normal(4);
        tones[2] = Some(Tone::Heavy);
        let found = detect_in("600519", &input(&bars, &tones, None), false);
        assert_eq!(rules(&found), vec![Rule::R2]);
        let s = &found[0];
        assert_eq!(s.entry, px("1523"));
        assert_eq!(s.text, "R2 600519：收盘 1,523.00 站上 H₁ 1,520.00，量比 1.0");
        // One bar short: the heavy bar is the last one.
        assert!(detect_in("600519", &input(&bars[..3], &tones[..3], None), false).is_empty());
        // The volume is not heavy.
        assert!(detect_in("600519", &input(&bars, &normal(4), None), false).is_empty());
        // The next bar falls back into the area.
        let back = series(&["1510", "1519", "1522", "1519"]);
        assert!(detect_in("600519", &input(&back, &tones, None), false).is_empty());
    }

    #[test]
    fn signals_r3_golden() {
        let l0 = Some(Levels {
            poc: px("1518.00"),
            vah: px("1525.00"),
            val: px("1500.00"),
        });
        let bars = series(&["1517", "1514.50", "1516"]);
        let mut tones = normal(3);
        tones[1] = Some(Tone::Light);
        let found = detect_in("600519", &input(&bars, &tones, l0), false);
        assert_eq!(rules(&found), vec![Rule::R3]);
        assert_eq!(found[0].text, "R3 600519：POC 回测 P₁ 1,515.00 后收盘 1,516.00 站回");
        // The test bar is not on light volume.
        assert!(detect_in("600519", &input(&bars, &normal(3), l0), false).is_empty());
        // The bar after it does not get back above P1.
        let weak = series(&["1517", "1514.50", "1514.90"]);
        assert!(detect_in("600519", &input(&weak, &tones, l0), false).is_empty());
        // The developing point of control is not above the last one's.
        let flat = Some(Levels {
            poc: px("1515.00"),
            vah: px("1525.00"),
            val: px("1500.00"),
        });
        assert!(detect_in("600519", &input(&bars, &tones, flat), false).is_empty());
        // The test bar is more than a row away from P1.
        let far = series(&["1517", "1512", "1516"]);
        assert!(detect_in("600519", &input(&far, &tones, l0), false).is_empty());
        // One bar short.
        assert!(detect_in("600519", &input(&bars[..2], &tones[..2], l0), false).is_empty());
    }

    #[test]
    fn signals_r4_golden() {
        let bars = series(&["1510", "1522", "1518"]);
        let mut tones = normal(3);
        tones[1] = Some(Tone::Light);
        // Only what is held can be exited.
        assert!(detect_in("600519", &input(&bars, &tones, None), false).is_empty());
        let found = detect_in("600519", &input(&bars, &tones, None), true);
        assert_eq!(rules(&found), vec![Rule::R4]);
        assert_eq!(
            found[0].text,
            "R4 600519：冲高 H₁ 1,520.00 时缩量，收盘 1,518.00 已回到 H₁ 之下，持仓宜出场"
        );
        // The breakout was not on light volume.
        assert!(detect_in("600519", &input(&bars, &normal(3), None), true).is_empty());
        // The next bar is still above H1.
        let up = series(&["1510", "1522", "1524"]);
        assert!(detect_in("600519", &input(&up, &tones, None), true).is_empty());
        // One bar short.
        assert!(detect_in("600519", &input(&bars[..2], &tones[..2], None), true).is_empty());
    }

    #[test]
    fn signals_need_a_completed_segment_and_a_completed_bar() {
        let bars = series(&["1510", "1495", "1500", "1505"]);
        let tones = normal(4);
        let none = Input {
            l1: None,
            ..input(&bars, &tones, None)
        };
        assert!(detect_in("600519", &none, true).is_empty());
        assert!(detect_in("600519", &input(&[], &[], None), true).is_empty());
        let mut forming = bars.clone();
        forming.iter_mut().for_each(|b| b.is_final = false);
        assert!(detect_in("600519", &input(&forming, &normal(4), None), true).is_empty());
    }

    #[test]
    fn no_signal_names_a_stop_or_a_target() {
        let l0 = Some(Levels {
            poc: px("1518.00"),
            vah: px("1525.00"),
            val: px("1500.00"),
        });
        let mut heavy = normal(4);
        heavy[2] = Some(Tone::Heavy);
        let mut light3 = normal(3);
        light3[1] = Some(Tone::Light);
        let cases = [
            detect_in(
                "600519",
                &input(&series(&["1510", "1495", "1500", "1505"]), &normal(4), None),
                false,
            ),
            detect_in(
                "600519",
                &input(&series(&["1510", "1519", "1522", "1523"]), &heavy, None),
                false,
            ),
            detect_in(
                "600519",
                &input(&series(&["1517", "1514.50", "1516"]), &light3, l0),
                false,
            ),
            detect_in(
                "600519",
                &input(&series(&["1510", "1522", "1518"]), &light3, None),
                true,
            ),
        ];
        for found in &cases {
            assert_eq!(found.len(), 1);
            for word in ["止损", "停损", "止盈", "目标"] {
                assert!(!found[0].text.contains(word), "{}", found[0].text);
            }
        }
    }

    #[test]
    fn a_breakout_is_heavy_volume_closing_above_the_bar_before() {
        let mut bars = series(&["1510", "1512"]);
        let mut tones = normal(2);
        assert_eq!(breakout(&bars, &tones), None);
        tones[1] = Some(Tone::Heavy);
        // High of the first bar is 1510.5, the close of the second is 1512.
        assert_eq!(breakout(&bars, &tones), Some(bars[1].bar_end_us));
        bars[1].close = px("1510.2");
        assert_eq!(breakout(&bars, &tones), None);
        assert_eq!(breakout(&[], &[]), None);
    }
}
