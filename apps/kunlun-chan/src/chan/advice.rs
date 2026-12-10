//! The tags she writes at the start of a sentence when she advises the player or warns them:
//! `[建议 买 600519]`, `[建议 卖 600519]` and `[警告 600519]`. The program reads them out of what
//! she says (a decision's line, an unprompted line, a reply in the chat) and keeps them for the
//! last three trading days, so that a trade of the player soon after one can be told apart.
//!
//! Each piece of advice can be taken once and each warning can be ignored once: the log marks them
//! as they are used.

use kunlun_client::Side;
use kunlun_trading_app::model::positions::shanghai_day;
use serde::{Deserialize, Serialize};

use super::clock::weekdays_between;

/// The trading days a piece of advice is kept, today included.
pub const KEPT_DAYS: u32 = 3;
/// Two tags of one kind for one symbol closer than this are one, in microseconds.
pub const SAME_TAG_US: u64 = 60 * 1_000_000;

/// What a tag asks of the player.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AdviceKind {
    /// Buy the symbol
    Buy,
    /// Sell the symbol
    Sell,
    /// Keep away from the symbol
    Warn,
}

/// One tag read from her words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Advice {
    /// What it asks
    pub kind: AdviceKind,
    /// The six-digit code
    pub symbol: String,
    /// When she said it (unix microseconds)
    pub ts_us: u64,
}

/// The tag at the start of `line`, with the kind and the code.
fn tag_of(line: &str) -> Option<(AdviceKind, String)> {
    let rest = line.trim_start().strip_prefix('[')?;
    let inner = rest[..rest.find(']')?].trim();
    let (kind, code) = if let Some(after) = inner.strip_prefix("建议") {
        let after = after.trim_start();
        let (kind, code) = if let Some(c) = after.strip_prefix('买') {
            (AdviceKind::Buy, c)
        } else {
            (AdviceKind::Sell, after.strip_prefix('卖')?)
        };
        (kind, code)
    } else {
        (AdviceKind::Warn, inner.strip_prefix("警告")?)
    };
    let code = code.trim();
    (code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())).then(|| (kind, code.to_string()))
}

/// The tags that start a line of `text`, said at `ts_us`. Anything else in the text is ignored.
pub fn parse(text: &str, ts_us: u64) -> Vec<Advice> {
    text.lines()
        .filter_map(tag_of)
        .map(|(kind, symbol)| Advice { kind, symbol, ts_us })
        .collect()
}

/// A tag in the log with what became of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Logged {
    /// Its number
    pub id: u64,
    /// The tag
    #[serde(flatten)]
    pub advice: Advice,
    /// The player took it (advice only)
    #[serde(default)]
    pub taken: bool,
    /// The player's loss after ignoring it was counted (warnings only)
    #[serde(default)]
    pub fired: bool,
}

/// The tags of the last trading days.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdviceLog {
    items: Vec<Logged>,
    next_id: u64,
    dirty: bool,
}

impl AdviceLog {
    /// The log of `items`, numbered on from the largest number.
    pub fn from_items(items: Vec<Logged>) -> Self {
        let next_id = items.iter().map(|l| l.id).max().map_or(1, |m| m + 1);
        AdviceLog {
            items,
            next_id,
            dirty: false,
        }
    }

    /// The tags kept, oldest first.
    pub fn items(&self) -> &[Logged] {
        &self.items
    }

    /// Keeps `found`, leaving out a tag the log already holds for the same symbol and kind within
    /// [`SAME_TAG_US`]. Returns how many were new.
    pub fn record(&mut self, found: Vec<Advice>) -> usize {
        let mut added = 0;
        for advice in found {
            let known = self.items.iter().any(|l| {
                l.advice.kind == advice.kind
                    && l.advice.symbol == advice.symbol
                    && l.advice.ts_us.abs_diff(advice.ts_us) < SAME_TAG_US
            });
            if known {
                continue;
            }
            let id = self.next_id.max(1);
            self.items.push(Logged {
                id,
                advice,
                taken: false,
                fired: false,
            });
            self.next_id = id + 1;
            self.dirty = true;
            added += 1;
        }
        added
    }

    /// Drops what is older than [`KEPT_DAYS`] trading days at `today` (`YYYYMMDD`).
    pub fn prune(&mut self, today: u32) {
        let before = self.items.len();
        self.items.retain(|l| {
            shanghai_day(l.advice.ts_us).is_none_or(|day| day >= today || weekdays_between(day, today) < KEPT_DAYS)
        });
        self.dirty |= self.items.len() != before;
    }

    /// Whether a fill of `side` in `symbol` at `ts_us` takes a piece of advice said at most
    /// `within_us` before it; the advice is marked, so one fill takes one piece once.
    pub fn take_advice(&mut self, symbol: &str, side: Side, ts_us: u64, within_us: u64) -> bool {
        let wanted = match side {
            Side::Buy => AdviceKind::Buy,
            Side::Sell => AdviceKind::Sell,
        };
        let found = self.items.iter_mut().find(|l| {
            !l.taken
                && l.advice.kind == wanted
                && l.advice.symbol == symbol
                && ts_us >= l.advice.ts_us
                && ts_us - l.advice.ts_us <= within_us
        });
        match found {
            Some(l) => {
                l.taken = true;
                self.dirty = true;
                true
            }
            None => false,
        }
    }

    /// The number of the newest warning on `symbol` said at most `within_us` before `ts_us`.
    pub fn warning_before(&self, symbol: &str, ts_us: u64, within_us: u64) -> Option<u64> {
        self.items
            .iter()
            .rev()
            .find(|l| {
                l.advice.kind == AdviceKind::Warn
                    && l.advice.symbol == symbol
                    && ts_us >= l.advice.ts_us
                    && ts_us - l.advice.ts_us <= within_us
            })
            .map(|l| l.id)
    }

    /// Counts the loss after warning `id`; true the first time, false when it was counted or is
    /// not in the log.
    pub fn fire_warning(&mut self, id: u64) -> bool {
        match self.items.iter_mut().find(|l| l.id == id && !l.fired) {
            Some(l) => {
                l.fired = true;
                self.dirty = true;
                true
            }
            None => false,
        }
    }

    /// Whether the log changed since it was saved.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Notes that the log was saved.
    pub fn mark_saved(&mut self) {
        self.dirty = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: u64 = 60 * 1_000_000;

    /// The minutes after the morning open of a Wednesday.
    fn at(minutes: u64) -> u64 {
        crate::chan::clock::slot_time_us(20_261_209, (9, 30)).unwrap() + minutes * MINUTE
    }

    fn advice(kind: AdviceKind, symbol: &str, minutes: u64) -> Advice {
        Advice {
            kind,
            symbol: symbol.to_string(),
            ts_us: at(minutes),
        }
    }

    #[test]
    fn parse_reads_the_three_tag_forms_and_ignores_the_rest() {
        let found = parse(
            "[建议 买 600519] 回踩价值区可以看\n[建议 卖 000001]\n  [警告 300750] 放量下杀",
            at(0),
        );
        assert_eq!(
            found.iter().map(|a| (a.kind, a.symbol.as_str())).collect::<Vec<_>>(),
            [
                (AdviceKind::Buy, "600519"),
                (AdviceKind::Sell, "000001"),
                (AdviceKind::Warn, "300750")
            ]
        );
        assert!(found.iter().all(|a| a.ts_us == at(0)));
        // Spaces around and inside are tolerated; a tag not at the start of a line is not one.
        assert_eq!(parse("[建议买 600519]", 1).len(), 1);
        assert_eq!(parse("[ 警告  600519 ]", 1).len(), 1);
        for not in [
            "说好了 [建议 买 600519]",
            "[建议 买 60051]",
            "[建议 买 6005190]",
            "[建议 持有 600519]",
            "[建议 买 60051a]",
            "[观察 600519]",
            "【建议 买 600519】",
            "[建议 买 600519",
            "",
        ] {
            assert!(parse(not, 1).is_empty(), "{not:?}");
        }
    }

    #[test]
    fn the_same_tag_twice_in_a_minute_is_one() {
        let mut log = AdviceLog::default();
        assert_eq!(log.record(vec![advice(AdviceKind::Buy, "600519", 0)]), 1);
        assert_eq!(log.record(vec![advice(AdviceKind::Buy, "600519", 0)]), 0);
        assert_eq!(log.record(vec![advice(AdviceKind::Sell, "600519", 0)]), 1);
        assert_eq!(log.record(vec![advice(AdviceKind::Buy, "000001", 0)]), 1);
        assert_eq!(log.record(vec![advice(AdviceKind::Buy, "600519", 2)]), 1);
        assert_eq!(log.items().len(), 4);
    }

    #[test]
    fn advice_is_taken_within_its_window_once_and_by_the_right_side() {
        let mut log = AdviceLog::default();
        log.record(vec![advice(AdviceKind::Buy, "600519", 0)]);
        let ten = 10 * MINUTE;
        assert!(!log.take_advice("600519", Side::Sell, at(1), ten), "the other side");
        assert!(!log.take_advice("000001", Side::Buy, at(1), ten), "the other symbol");
        assert!(
            !log.take_advice("600519", Side::Buy, at(0) - 1, ten),
            "before it was said"
        );
        assert!(
            !log.take_advice("600519", Side::Buy, at(10) + 1, ten),
            "after the window"
        );
        assert!(log.take_advice("600519", Side::Buy, at(10), ten), "on the last second");
        assert!(!log.take_advice("600519", Side::Buy, at(10), ten), "once");
    }

    #[test]
    fn a_warning_is_found_within_thirty_minutes_and_fires_once() {
        let mut log = AdviceLog::default();
        log.record(vec![advice(AdviceKind::Warn, "600519", 0)]);
        let thirty = 30 * MINUTE;
        let id = log.warning_before("600519", at(29), thirty).expect("inside the window");
        assert!(log.warning_before("600519", at(31), thirty).is_none());
        assert!(log.warning_before("000001", at(1), thirty).is_none());
        assert!(log.fire_warning(id));
        assert!(!log.fire_warning(id), "once");
        assert!(!log.fire_warning(id + 100));
    }

    #[test]
    fn the_log_keeps_three_trading_days() {
        let mut log = AdviceLog::default();
        // Wednesday, then each of the following weekdays.
        let day = |n: u64| at(0) + n * 24 * 60 * MINUTE;
        log.record(vec![
            Advice {
                kind: AdviceKind::Buy,
                symbol: "600519".into(),
                ts_us: day(0),
            },
            Advice {
                kind: AdviceKind::Buy,
                symbol: "000001".into(),
                ts_us: day(1),
            },
        ]);
        // Thursday and Friday: both stay (Wednesday is the third day back).
        log.prune(shanghai_day(day(2)).unwrap());
        assert_eq!(log.items().len(), 2);
        // Monday: Wednesday is the fourth trading day back and goes, Thursday stays.
        log.prune(shanghai_day(day(5)).unwrap());
        assert_eq!(log.items().len(), 1);
        assert_eq!(log.items()[0].advice.symbol, "000001");
    }

    #[test]
    fn the_log_numbers_on_after_a_reload() {
        let mut log = AdviceLog::default();
        log.record(vec![advice(AdviceKind::Warn, "600519", 0)]);
        let again = AdviceLog::from_items(log.items().to_vec());
        assert!(!again.is_dirty());
        let mut again = again;
        again.record(vec![advice(AdviceKind::Warn, "000001", 0)]);
        assert_eq!(again.items().iter().map(|l| l.id).collect::<Vec<_>>(), [1, 2]);
    }
}
