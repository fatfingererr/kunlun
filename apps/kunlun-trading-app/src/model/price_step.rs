//! The step of the price fields: how much the arrows beside a price move it.
//!
//! The new order form and the replace form have `▲ 0.01 ▼` right of their price. The number between
//! the arrows is typed by the user and is one per market ([`PriceSteps`]): the A-share step and the
//! FX step are kept apart, and the field shows the one of the symbol's market. They are kept on this
//! computer from one run to the next, in `cache/price_steps.json` next to the executable
//! ([`load`], [`save`]).
//!
//! What a symbol uses is the kept step fitted to the symbol's tick ([`fit`]): a whole number of
//! ticks, at least one and at most [`MAX_TICKS`]. The kept number itself stays, so that a step too
//! small for one symbol is as it was for the next. The tick is 0.01 for A-shares, and for FX the last
//! decimal the pair is quoted with, 0.00001, or 0.001 against the yen ([`tick_of`]).
//!
//! ```json
//! {"cna":"0.01","fx":"0.0001"}
//! ```

use std::io;
use std::path::{Path, PathBuf};

use kunlun_client::common::market::MarketParams;
use kunlun_client::{Market, Price};
use serde::{Deserialize, Serialize};

use super::cache_file;
use super::input::{parse_price, symbol_hint};

/// The largest step in ticks: 10.00 for an A-share.
pub const MAX_TICKS: i128 = 1_000;

/// The file's name in `cache/`.
pub const FILE: &str = "price_steps.json";

/// The file kept for the App started from `exe_dir`.
pub fn file_in(exe_dir: &Path) -> PathBuf {
    cache_file::file_in(exe_dir, FILE)
}

/// The market of `symbol` and its tick, the smallest change of its price; `None` while the symbol is
/// not recognised.
pub fn tick_of(symbol: &str) -> Option<(Market, Price)> {
    let market = symbol_hint(symbol).market()?;
    let scale = MarketParams::default_for(market).price_scale_for(symbol.trim());
    Some((market, Price::new(1, scale)?))
}

/// `price` as a number of `tick`s, rounded to the nearest, halves up; `None` when it is out of reach.
fn in_ticks(price: Price, tick: Price) -> Option<i128> {
    let up = 10i128.checked_pow(u32::from(tick.scale))?;
    let down = 10i128.checked_pow(u32::from(price.scale))?;
    let scaled = i128::from(price.mantissa).checked_mul(up)?;
    Some((scaled + down / 2).div_euclid(down))
}

/// `ticks` times `tick`, written with the tick's decimals.
fn of_ticks(ticks: i128, tick: Price) -> Option<Price> {
    Price::new(i64::try_from(ticks).ok()?, tick.scale)
}

/// `step` as a symbol with `tick` uses it: whole ticks, from one to [`MAX_TICKS`].
pub fn fit(step: Price, tick: Price) -> Price {
    let ticks = in_ticks(step, tick).unwrap_or(1).clamp(1, MAX_TICKS);
    of_ticks(ticks, tick).unwrap_or(tick)
}

/// `price` moved by `step` up or down, on the grid of `tick`: never below one tick, and where it is
/// when it cannot go further.
pub fn moved(price: Price, step: Price, tick: Price, up: bool) -> Price {
    let (Some(at), Some(by)) = (in_ticks(price, tick), in_ticks(step, tick)) else {
        return price;
    };
    let to = if up { at + by } else { (at - by).max(1) };
    of_ticks(to, tick).unwrap_or(price)
}

/// The step of each market as the user set it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriceSteps {
    cna: Price,
    fx: Price,
    /// Set since it was last kept in the file
    changed: bool,
}

impl Default for PriceSteps {
    /// One tick for A-shares, a pip for FX.
    fn default() -> Self {
        let step = |mantissa, scale| Price::new(mantissa, scale).unwrap_or(Price::ZERO);
        PriceSteps {
            cna: step(1, 2),
            fx: step(1, 4),
            changed: false,
        }
    }
}

impl PriceSteps {
    /// The step a symbol of `market` with `tick` uses.
    pub fn step(&self, market: Market, tick: Price) -> Price {
        let kept = match market {
            Market::CnA => self.cna,
            Market::Fx => self.fx,
        };
        fit(kept, tick)
    }

    /// Takes `text` typed for a symbol of `market` with `tick` as the market's step, fitted to the
    /// tick. Text that is no number above 0 leaves the step as it is.
    pub fn type_step(&mut self, market: Market, tick: Price, text: &str) {
        let Ok(typed) = parse_price(text) else {
            return;
        };
        let step = fit(typed, tick);
        let kept = match market {
            Market::CnA => &mut self.cna,
            Market::Fx => &mut self.fx,
        };
        if *kept != step {
            *kept = step;
            self.changed = true;
        }
    }

    /// Whether a step was set since the last call, which says it is kept now.
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }
}

/// The file's contents: the decimal text of each market's step.
#[derive(Debug, Serialize, Deserialize)]
struct StepsFile {
    #[serde(default)]
    cna: String,
    #[serde(default)]
    fx: String,
}

/// The steps kept in the file at `path`; the usual ones without the file, and for a market whose
/// entry is no number above 0. An error (English, for the log) for a file that cannot be read.
pub fn load(path: &Path) -> Result<PriceSteps, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(PriceSteps::default());
        }
        Err(e) => {
            return Err(format!("cannot be read: {e}"));
        }
    };
    let file: StepsFile = serde_json::from_str(&text).map_err(|e| format!("is not a list of price steps: {e}"))?;
    let usual = PriceSteps::default();
    Ok(PriceSteps {
        cna: parse_price(&file.cna).unwrap_or(usual.cna),
        fx: parse_price(&file.fx).unwrap_or(usual.fx),
        changed: false,
    })
}

/// Keeps `steps` in the file at `path`, in place of what it held.
pub fn save(path: &Path, steps: &PriceSteps) -> io::Result<()> {
    let file = StepsFile {
        cna: steps.cna.to_string(),
        fx: steps.fx.to_string(),
    };
    let mut text = serde_json::to_string(&file).unwrap_or_else(|_| "{}".into());
    text.push('\n');
    cache_file::write_replacing(path, &text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(text: &str) -> Price {
        text.parse().unwrap()
    }

    #[test]
    fn the_tick_is_the_markets_and_for_a_yen_pair_its_own() {
        assert_eq!(tick_of("600519"), Some((Market::CnA, px("0.01"))));
        assert_eq!(tick_of(" EURUSD "), Some((Market::Fx, px("0.00001"))));
        assert_eq!(tick_of("USDJPY"), Some((Market::Fx, px("0.001"))));
        for unknown in ["", "60", "ABCDEF"] {
            assert_eq!(tick_of(unknown), None, "{unknown:?}");
        }
    }

    #[test]
    fn a_step_is_whole_ticks_from_one_to_the_most() {
        let tick = px("0.01");
        for (typed, used) in [
            ("0.01", "0.01"),
            ("0.05", "0.05"),
            ("0.001", "0.01"),
            ("0.004", "0.01"),
            ("0.015", "0.02"),
            ("0.123", "0.12"),
            ("1", "1.00"),
            ("10", "10.00"),
            ("10.01", "10.00"),
            ("99999999", "10.00"),
        ] {
            assert_eq!(fit(px(typed), tick).to_string(), used, "{typed}");
        }
    }

    #[test]
    fn the_arrows_move_the_price_on_its_grid_and_never_to_nothing() {
        let tick = px("0.01");
        let step = px("0.05");
        assert_eq!(moved(px("1455"), step, tick, true).to_string(), "1455.05");
        assert_eq!(moved(px("1455.00"), step, tick, false).to_string(), "1454.95");
        assert_eq!(moved(px("10.003"), px("0.01"), tick, true).to_string(), "10.01");
        assert_eq!(moved(px("0.03"), step, tick, false).to_string(), "0.01");
        assert_eq!(moved(px("0.01"), step, tick, false).to_string(), "0.01");
        let pip = px("0.0001");
        assert_eq!(moved(px("1.08345"), pip, px("0.00001"), true).to_string(), "1.08355");
        // Further than a price can be written: it stays.
        let most = Price::new(i64::MAX, 2).unwrap();
        assert_eq!(moved(most, step, tick, true), most);
    }

    #[test]
    fn each_market_keeps_its_own_step_and_a_symbol_fits_it_without_changing_it() {
        let (cna, fx, yen) = (px("0.01"), px("0.00001"), px("0.001"));
        let mut s = PriceSteps::default();
        assert_eq!(s.step(Market::CnA, cna).to_string(), "0.01");
        assert_eq!(s.step(Market::Fx, fx).to_string(), "0.00010");
        s.type_step(Market::CnA, cna, "0.5");
        assert!(s.take_changed() && !s.take_changed());
        assert_eq!(s.step(Market::CnA, cna).to_string(), "0.50");
        assert_eq!(
            s.step(Market::Fx, fx).to_string(),
            "0.00010",
            "the other market is as it was"
        );
        // The pip is below the tick of a yen pair: one tick there, the pip again elsewhere.
        assert_eq!(s.step(Market::Fx, yen).to_string(), "0.001");
        assert_eq!(s.step(Market::Fx, fx).to_string(), "0.00010");
        for nothing in ["", "0", "0.", "-1", "abc"] {
            s.type_step(Market::CnA, cna, nothing);
            assert_eq!(s.step(Market::CnA, cna).to_string(), "0.50", "{nothing:?}");
        }
        assert!(!s.take_changed());
        s.type_step(Market::CnA, cna, "0.001");
        assert_eq!(s.step(Market::CnA, cna), cna, "below the tick: one tick");
    }

    #[test]
    fn the_steps_are_there_again_in_the_next_run() {
        let dir = tempfile::tempdir().unwrap();
        let path = file_in(dir.path());
        assert_eq!(path, dir.path().join("cache").join("price_steps.json"));
        assert_eq!(load(&path), Ok(PriceSteps::default()), "no file yet");
        let mut s = PriceSteps::default();
        s.type_step(Market::CnA, px("0.01"), "0.05");
        s.type_step(Market::Fx, px("0.00001"), "0.001");
        save(&path, &s).unwrap();
        let mut read = load(&path).unwrap();
        assert!(!read.take_changed(), "what was read is kept already");
        assert_eq!(read.step(Market::CnA, px("0.01")).to_string(), "0.05");
        assert_eq!(read.step(Market::Fx, px("0.00001")).to_string(), "0.00100");
        // An entry that is no step falls back to the usual one; a broken file is told.
        std::fs::write(&path, "{\"cna\":\"0.02\",\"fx\":\"x\"}").unwrap();
        let read = load(&path).unwrap();
        assert_eq!(read.step(Market::CnA, px("0.01")).to_string(), "0.02");
        assert_eq!(read.step(Market::Fx, px("0.00001")).to_string(), "0.00010");
        std::fs::write(&path, "nothing").unwrap();
        assert!(load(&path).unwrap_err().starts_with("is not a list of price steps"));
    }
}
