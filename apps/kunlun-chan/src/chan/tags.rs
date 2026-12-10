//! What the player's own trades say about how they trade, and how it moves her parameters.
//!
//! Only fills of orders the player sent from this window are looked at. A buy is tagged by the
//! last completed 5-minute bars and by her decisions and the player's own open position:
//!
//! | Tag | Holds when |
//! |---|---|
//! | followed her | a decision of hers in the same symbol and direction was made at most 15 minutes before the fill |
//! | chased | the price is at least 99.5% of the highest high and at least 102% of the lowest low of the last 6 bars |
//! | against the trend | the last 6 closes fall bar by bar, by 1% or more from the first to the last, and the price is under the developing segment's point of control (only the first two when there is no segment) |
//! | averaged down | the player's position in the symbol is down 3% or more at the fill's price |
//!
//! A sell is tagged *kept the stop* when its price is at or under the symbol's reference level (one
//! tick under the value area of the last completed segment, see
//! [`suggested_stop`](crate::character::rule::suggested_stop)) and the price had first fallen
//! through it at most two bars (10 minutes) before: the player cut a loss in time. The level is no
//! order of anyone's.
//! A sell can also be tagged *followed her*.
//!
//! The player's buys are kept as lots, one per fill, that the player's sells take off first in first
//! out. A lot that closes fully makes a parameter event: a lot that followed her and made money,
//! a lot that chased and lost money, a lot bought within 30 minutes after a warning of hers on the
//! symbol that lost money. A fill within 10 minutes after her advice in its direction takes the
//! advice. Every number that decides a tag is in [`TagCfg`].
//!
//! `player.json` keeps the lots, the tags counted today and the tags she wrote ([`super::advice`]).

use std::collections::{BTreeMap, BTreeSet};

use kunlun_client::{Amount, BarItem, Price, Side};
use serde::{Deserialize, Serialize};

use super::advice::{AdviceLog, Logged};
use super::trades::{price_str, DecisionRecord};
use crate::character::params::ParamEvent;
use crate::i18n::ZH;

/// Version of the file.
const VERSION: u32 = 1;

/// A way the player trades.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tag {
    /// A fill in the direction of a decision of hers soon after it
    FollowedHer,
    /// A buy at the top of what the bars just did
    Chased,
    /// A buy while the price was falling
    AgainstTrend,
    /// A sell that cut a loss soon after the price fell through the reference level
    KeptStop,
    /// A buy into a position that is down
    AveragedDown,
}

impl Tag {
    /// Every tag, in the order the card lists them.
    pub const ALL: [Tag; 5] = [
        Tag::FollowedHer,
        Tag::Chased,
        Tag::AgainstTrend,
        Tag::KeptStop,
        Tag::AveragedDown,
    ];

    /// The words of the card.
    pub fn word(self) -> &'static str {
        match self {
            Tag::FollowedHer => ZH.tag_followed,
            Tag::Chased => ZH.tag_chased,
            Tag::AgainstTrend => ZH.tag_against,
            Tag::KeptStop => ZH.tag_kept_stop,
            Tag::AveragedDown => ZH.tag_averaged,
        }
    }
}

/// The numbers that decide the tags and the events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TagCfg {
    /// How long after a decision of hers a fill follows it, in microseconds
    pub follow_us: u64,
    /// The bars a chase and a fall are measured over
    pub bars: usize,
    /// A chase pays at least this share of the highest high: numerator, denominator
    pub chase_near_high: (i128, i128),
    /// A chase pays at least this multiple of the lowest low
    pub chase_above_low: (i128, i128),
    /// A fall is at least this share of the first close
    pub fall: (i128, i128),
    /// A position is down at least this share of its cost to be averaged down
    pub average_down: (i128, i128),
    /// A sell cuts a loss in time at most this long after the price fell through the reference level,
    /// in microseconds
    pub stop_us: u64,
    /// A fill takes advice said at most this long before it, in microseconds
    pub advice_us: u64,
    /// A buy ignores a warning said at most this long before it, in microseconds
    pub warning_us: u64,
}

impl Default for TagCfg {
    fn default() -> Self {
        let minute = 60 * 1_000_000;
        TagCfg {
            follow_us: 15 * minute,
            bars: 6,
            chase_near_high: (995, 1000),
            chase_above_low: (102, 100),
            fall: (1, 100),
            average_down: (3, 100),
            stop_us: 10 * minute,
            advice_us: 10 * minute,
            warning_us: 30 * minute,
        }
    }
}

/// A fill of the player's.
#[derive(Debug, Clone, Copy)]
pub struct PlayerFill<'a> {
    /// The symbol
    pub symbol: &'a str,
    /// The side
    pub side: Side,
    /// Shares
    pub qty: u64,
    /// The price
    pub price: Price,
    /// When (unix microseconds)
    pub ts_us: u64,
}

/// What a buy is measured against.
#[derive(Debug, Clone, Copy)]
pub struct BuyCtx<'a> {
    /// The symbol's bars, oldest first
    pub bars: &'a [BarItem],
    /// The point of control of the segment still forming
    pub developing_poc: Option<Price>,
    /// Her decisions, oldest first
    pub decisions: &'a [DecisionRecord],
    /// The average cost of the account's position, for a position the lots do not know
    pub account_cost: Option<Price>,
}

/// What a sell is measured against.
#[derive(Debug, Clone, Copy)]
pub struct SellCtx<'a> {
    /// The symbol's bars, oldest first
    pub bars: &'a [BarItem],
    /// Her decisions, oldest first
    pub decisions: &'a [DecisionRecord],
    /// The reference level of the symbol
    pub level: Option<Price>,
}

/// `a` and `b` at the larger of their scales.
fn aligned(a: Price, b: Price) -> (i128, i128) {
    let scale = a.scale.max(b.scale);
    let up = |p: Price| i128::from(p.mantissa) * 10i128.pow(u32::from(scale - p.scale));
    (up(a), up(b))
}

/// Whether `a` is at least `num / den` of `b`.
fn at_least(a: Price, b: Price, (num, den): (i128, i128)) -> bool {
    let (a, b) = aligned(a, b);
    a * den >= b * num
}

/// The bars that ended by `ts_us`, the newest `n` of them, oldest first.
fn last_completed(bars: &[BarItem], ts_us: u64, n: usize) -> &[BarItem] {
    let done = bars.partition_point(|b| u64::try_from(b.bar_end_us).is_ok_and(|t| t <= ts_us));
    &bars[done.saturating_sub(n)..done]
}

/// Whether one of her decisions in `symbol` to `side` was made in the `follow_us` before `ts_us`.
fn follows_her(fill: &PlayerFill<'_>, decisions: &[DecisionRecord], cfg: &TagCfg) -> bool {
    let word = match fill.side {
        Side::Buy => "buy",
        Side::Sell => "sell",
    };
    decisions.iter().any(|d| {
        d.action == word
            && d.skipped.is_none()
            && d.symbol.as_deref() == Some(fill.symbol)
            && fill.ts_us >= d.ts_us
            && fill.ts_us - d.ts_us <= cfg.follow_us
    })
}

/// The tags of a buy of the player's. `held_cost` is the average price the player's position in the
/// symbol was bought at before the fill, when there is one.
pub fn tag_buy(fill: &PlayerFill<'_>, held_cost: Option<Price>, ctx: &BuyCtx<'_>, cfg: &TagCfg) -> BTreeSet<Tag> {
    let mut tags = BTreeSet::new();
    if follows_her(fill, ctx.decisions, cfg) {
        tags.insert(Tag::FollowedHer);
    }
    let bars = last_completed(ctx.bars, fill.ts_us, cfg.bars);
    if bars.len() == cfg.bars {
        let high = bars.iter().map(|b| b.high).max_by(|a, b| a.cmp_value(b));
        let low = bars.iter().map(|b| b.low).min_by(|a, b| a.cmp_value(b));
        if let (Some(high), Some(low)) = (high, low) {
            if at_least(fill.price, high, cfg.chase_near_high) && at_least(fill.price, low, cfg.chase_above_low) {
                tags.insert(Tag::Chased);
            }
        }
        let falling = bars.windows(2).all(|w| w[1].close.cmp_value(&w[0].close).is_lt());
        let (first, last) = (bars[0].close, bars[bars.len() - 1].close);
        let (a, b) = aligned(first, last);
        let fell = (a - b) * cfg.fall.1 >= a * cfg.fall.0;
        let under = ctx.developing_poc.is_none_or(|p| fill.price.cmp_value(&p).is_lt());
        if falling && fell && under {
            tags.insert(Tag::AgainstTrend);
        }
    }
    if let Some(cost) = held_cost.or(ctx.account_cost) {
        let (cost, now) = aligned(cost, fill.price);
        if cost > 0 && (cost - now) * cfg.average_down.1 >= cost * cfg.average_down.0 {
            tags.insert(Tag::AveragedDown);
        }
    }
    tags
}

/// The tags of a sell of the player's.
pub fn tag_sell(fill: &PlayerFill<'_>, ctx: &SellCtx<'_>, cfg: &TagCfg) -> BTreeSet<Tag> {
    let mut tags = BTreeSet::new();
    if follows_her(fill, ctx.decisions, cfg) {
        tags.insert(Tag::FollowedHer);
    }
    if let Some(level) = ctx.level.filter(|s| fill.price.cmp_value(s).is_le()) {
        let done = last_completed(ctx.bars, fill.ts_us, ctx.bars.len());
        // The first completed bar of the fill's day that traded under the level.
        let day = done.last().map(|b| b.bar_end_us.div_euclid(86_400_000_000));
        let broke = done
            .iter()
            .filter(|b| Some(b.bar_end_us.div_euclid(86_400_000_000)) == day)
            .find(|b| b.low.cmp_value(&level).is_lt())
            .and_then(|b| u64::try_from(b.bar_end_us).ok());
        // Without such a bar the fall through the level is the fill's own bar: no wait at all.
        if broke.is_none_or(|t| fill.ts_us.saturating_sub(t) <= cfg.stop_us) {
            tags.insert(Tag::KeptStop);
        }
    }
    tags
}

/// One of the player's buys, as far as it is still held.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayerLot {
    /// The symbol
    pub symbol: String,
    /// Shares still held
    pub remaining: u64,
    /// The price it was bought at
    #[serde(with = "price_str")]
    pub entry_px: Price,
    /// How it was bought
    pub tags: BTreeSet<Tag>,
    /// The warning of hers it was bought after
    #[serde(default)]
    pub warning: Option<u64>,
    /// What its sales made so far, in raw amount units
    #[serde(default)]
    pub realized: i128,
    /// When it was bought (unix microseconds)
    pub opened_us: u64,
}

/// A lot that was sold out.
#[derive(Debug, Clone, PartialEq)]
pub struct ClosedLot {
    /// How it was bought
    pub tags: BTreeSet<Tag>,
    /// The warning of hers it was bought after
    pub warning: Option<u64>,
    /// What it made over all its sales
    pub pnl: Amount,
}

/// The raw amount of `qty` shares at `price`.
fn raw(price: Price, qty: u64) -> i128 {
    Amount::per_unit(&price).0 * i128::from(qty)
}

/// The player's open buys.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlayerLots {
    lots: Vec<PlayerLot>,
}

impl PlayerLots {
    /// The lots, oldest first.
    pub fn lots(&self) -> &[PlayerLot] {
        &self.lots
    }

    /// Opens a lot.
    pub fn buy(&mut self, fill: &PlayerFill<'_>, tags: BTreeSet<Tag>, warning: Option<u64>) {
        if fill.qty == 0 {
            return;
        }
        self.lots.push(PlayerLot {
            symbol: fill.symbol.to_string(),
            remaining: fill.qty,
            entry_px: fill.price,
            tags,
            warning,
            realized: 0,
            opened_us: fill.ts_us,
        });
    }

    /// The average price of what is still held in `symbol`, rounded to the price's scale.
    pub fn average_cost(&self, symbol: &str) -> Option<Price> {
        let held: Vec<&PlayerLot> = self.lots.iter().filter(|l| l.symbol == symbol).collect();
        let shares: i128 = held.iter().map(|l| i128::from(l.remaining)).sum();
        if shares == 0 {
            return None;
        }
        let scale = held.iter().map(|l| l.entry_px.scale).max()?;
        let total: i128 = held
            .iter()
            .map(|l| {
                i128::from(l.entry_px.mantissa)
                    * 10i128.pow(u32::from(scale - l.entry_px.scale))
                    * i128::from(l.remaining)
            })
            .sum();
        Price::new(i64::try_from((total + shares / 2) / shares).ok()?, scale)
    }

    /// Takes a sale of `qty` shares at `price` off the lots of the symbol, first in first out;
    /// returns the lots that were sold out by it.
    pub fn sell(&mut self, symbol: &str, qty: u64, price: Price) -> Vec<ClosedLot> {
        let mut left = qty;
        let mut closed = Vec::new();
        for lot in self.lots.iter_mut().filter(|l| l.symbol == symbol && l.remaining > 0) {
            if left == 0 {
                break;
            }
            let take = left.min(lot.remaining);
            left -= take;
            lot.remaining -= take;
            lot.realized += raw(price, take) - raw(lot.entry_px, take);
            if lot.remaining == 0 {
                closed.push(ClosedLot {
                    tags: lot.tags.clone(),
                    warning: lot.warning,
                    pnl: Amount(lot.realized),
                });
            }
        }
        self.lots.retain(|l| l.remaining > 0);
        closed
    }
}

/// The player's trades as far as the program follows them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlayerBook {
    /// The open buys
    pub lots: PlayerLots,
    /// What she wrote
    pub advice: AdviceLog,
    day: u32,
    tags_today: BTreeMap<Tag, u32>,
    dirty: bool,
}

#[derive(Serialize, Deserialize)]
struct PlayerFile {
    version: u32,
    lots: Vec<PlayerLot>,
    #[serde(default)]
    day: u32,
    #[serde(default)]
    tags_today: BTreeMap<Tag, u32>,
    #[serde(default)]
    advice: Vec<Logged>,
}

impl PlayerBook {
    /// Starts day `day` (`YYYYMMDD`): the day's tags count from zero and old advice goes.
    pub fn on_day(&mut self, day: u32) {
        if day == 0 || day == self.day {
            return;
        }
        self.day = day;
        self.tags_today.clear();
        self.advice.prune(day);
        self.dirty = true;
    }

    /// The tags counted today.
    pub fn tags_today(&self) -> &BTreeMap<Tag, u32> {
        &self.tags_today
    }

    fn count(&mut self, tags: &BTreeSet<Tag>) {
        for tag in tags {
            *self.tags_today.entry(*tag).or_insert(0) += 1;
        }
        self.dirty |= !tags.is_empty();
    }

    /// Takes a buy of the player's: tags it, opens its lot and returns the events it makes.
    pub fn on_buy(
        &mut self,
        fill: &PlayerFill<'_>,
        ctx: &BuyCtx<'_>,
        cfg: &TagCfg,
    ) -> (BTreeSet<Tag>, Vec<ParamEvent>) {
        let held = self.lots.average_cost(fill.symbol);
        let tags = tag_buy(fill, held, ctx, cfg);
        self.count(&tags);
        let mut events = Vec::new();
        if self
            .advice
            .take_advice(fill.symbol, Side::Buy, fill.ts_us, cfg.advice_us)
        {
            events.push(ParamEvent::PlayerTookAdvice);
        }
        let warning = self.advice.warning_before(fill.symbol, fill.ts_us, cfg.warning_us);
        self.lots.buy(fill, tags.clone(), warning);
        self.dirty = true;
        (tags, events)
    }

    /// Takes a sale of the player's: tags it, takes it off the lots and returns the events it makes.
    pub fn on_sell(
        &mut self,
        fill: &PlayerFill<'_>,
        ctx: &SellCtx<'_>,
        cfg: &TagCfg,
    ) -> (BTreeSet<Tag>, Vec<ParamEvent>) {
        let tags = tag_sell(fill, ctx, cfg);
        self.count(&tags);
        let mut events = Vec::new();
        if self
            .advice
            .take_advice(fill.symbol, Side::Sell, fill.ts_us, cfg.advice_us)
        {
            events.push(ParamEvent::PlayerTookAdvice);
        }
        for lot in self.lots.sell(fill.symbol, fill.qty, fill.price) {
            let gain = lot.pnl.0 > 0;
            let loss = lot.pnl.0 < 0;
            if gain && lot.tags.contains(&Tag::FollowedHer) {
                events.push(ParamEvent::PlayerFollowedAndWon);
            }
            if loss && lot.tags.contains(&Tag::Chased) {
                events.push(ParamEvent::PlayerChasedAndLost);
            }
            if loss && lot.warning.is_some_and(|id| self.advice.fire_warning(id)) {
                events.push(ParamEvent::PlayerIgnoredWarningAndLost);
            }
        }
        self.dirty = true;
        (tags, events)
    }

    /// Reads what she wrote in `text`, said at `ts_us`; returns how many tags were new.
    pub fn read_words(&mut self, text: &str, ts_us: u64) -> usize {
        let added = self.advice.record(super::advice::parse(text, ts_us));
        self.dirty |= added > 0;
        added
    }

    /// Forgets everything.
    pub fn clear(&mut self) {
        *self = PlayerBook::default();
    }

    /// Whether the book changed since it was saved.
    pub fn is_dirty(&self) -> bool {
        self.dirty || self.advice.is_dirty()
    }

    /// Notes that the book was saved.
    pub fn mark_saved(&mut self) {
        self.dirty = false;
        self.advice.mark_saved();
    }

    /// The text of the file.
    pub fn to_json(&self) -> String {
        let file = PlayerFile {
            version: VERSION,
            lots: self.lots.lots.clone(),
            day: self.day,
            tags_today: self.tags_today.clone(),
            advice: self.advice.items().to_vec(),
        };
        let mut text = serde_json::to_string_pretty(&file).unwrap_or_default();
        text.push('\n');
        text
    }

    /// The book of the text of the file.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let file: PlayerFile = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if file.version != VERSION {
            return Err(format!("version {} is not {VERSION}", file.version));
        }
        Ok(PlayerBook {
            lots: PlayerLots { lots: file.lots },
            advice: AdviceLog::from_items(file.advice),
            day: file.day,
            tags_today: file.tags_today,
            dirty: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chan::clock::slot_time_us;

    const DAY: u32 = 20_261_209;
    const MINUTE: u64 = 60 * 1_000_000;

    fn px(text: &str) -> Price {
        text.parse().unwrap()
    }

    /// The time of a minute of the day.
    fn at(h: u8, m: u8) -> u64 {
        slot_time_us(DAY, (h, m)).unwrap()
    }

    /// A bar that ends at `end` with the given prices and a volume.
    fn bar(end: u64, o: &str, h: &str, l: &str, c: &str) -> BarItem {
        BarItem {
            bar_end_us: i64::try_from(end).unwrap(),
            open: px(o),
            high: px(h),
            low: px(l),
            close: px(c),
            volume: 1_000,
            is_final: true,
        }
    }

    /// Six bars ending at 10:00, 10:05, … 10:25 with `close(i)` closes and a 0.10 wick each way.
    fn six(close: impl Fn(usize) -> f64) -> Vec<BarItem> {
        (0..6)
            .map(|i| {
                let c = close(i);
                bar(
                    at(10, 0) + i as u64 * 5 * MINUTE,
                    &format!("{c:.2}"),
                    &format!("{:.2}", c + 0.10),
                    &format!("{:.2}", c - 0.10),
                    &format!("{c:.2}"),
                )
            })
            .collect()
    }

    fn fill<'a>(symbol: &'a str, side: Side, price: &str, ts_us: u64) -> PlayerFill<'a> {
        PlayerFill {
            symbol,
            side,
            qty: 100,
            price: px(price),
            ts_us,
        }
    }

    fn decision(action: &str, symbol: &str, ts_us: u64) -> DecisionRecord {
        DecisionRecord {
            id: format!("{DAY}-1"),
            ts_us,
            turn: "event".into(),
            action: action.into(),
            symbol: Some(symbol.into()),
            qty_req: Some(100),
            qty_sent: Some(100),
            price_req: None,
            price_sent: None,
            rule: None,
            confidence: None,
            client_ref: None,
            skipped: None,
            say: String::new(),
        }
    }

    fn ctx<'a>(bars: &'a [BarItem], decisions: &'a [DecisionRecord]) -> BuyCtx<'a> {
        BuyCtx {
            bars,
            developing_poc: None,
            decisions,
            account_cost: None,
        }
    }

    #[test]
    fn tags_follow_means_same_symbol_and_side_within_fifteen_minutes_of_her_decision() {
        let cfg = TagCfg::default();
        let made = at(10, 0);
        let decisions = [decision("buy", "600519", made)];
        let tagged = |symbol: &str, side: Side, ts: u64| {
            let f = fill(symbol, side, "10.00", ts);
            tag_buy(&f, None, &ctx(&[], &decisions), &cfg).contains(&Tag::FollowedHer)
        };
        assert!(
            tagged("600519", Side::Buy, made + 14 * MINUTE + 59_000_000),
            "14:59 after"
        );
        assert!(tagged("600519", Side::Buy, made + 15 * MINUTE), "exactly 15 minutes");
        assert!(
            !tagged("600519", Side::Buy, made + 15 * MINUTE + 1_000_000),
            "15:01 after"
        );
        assert!(!tagged("600519", Side::Buy, made - 1), "before she decided");
        assert!(!tagged("000001", Side::Buy, made + MINUTE), "another symbol");
        assert!(!tagged("600519", Side::Sell, made + MINUTE), "the other direction");
        // A decision that was not carried out is not one to follow.
        let mut skipped = decision("buy", "600519", made);
        skipped.skipped = Some("paused".into());
        let f = fill("600519", Side::Buy, "10.00", made + MINUTE);
        assert!(!tag_buy(&f, None, &ctx(&[], &[skipped]), &cfg).contains(&Tag::FollowedHer));
        // A sell follows a decision to sell.
        let sells = [decision("sell", "600519", made)];
        let f = fill("600519", Side::Sell, "10.00", made + MINUTE);
        let sell = SellCtx {
            bars: &[],
            decisions: &sells,
            level: None,
        };
        assert!(tag_sell(&f, &sell, &cfg).contains(&Tag::FollowedHer));
    }

    #[test]
    fn tags_chase_counter_trend_average_down_and_disciplined_stop_golden() {
        let cfg = TagCfg::default();
        let now = at(10, 30);
        let tags = |p: &str, bars: &[BarItem], poc: Option<Price>, held: Option<&str>| {
            let c = BuyCtx {
                developing_poc: poc,
                ..ctx(bars, &[])
            };
            tag_buy(&fill("600519", Side::Buy, p, now), held.map(px), &c, &cfg)
        };

        // Chase: the highs are 10.60 at most and the lows 10.20 or more; 10.55 is over 99.5% of 10.60
        // (10.547) and 10.54 is under it.
        let rising = six(|i| 10.30 + i as f64 * 0.04);
        assert!(tags("10.55", &rising, None, None).contains(&Tag::Chased), "at the top");
        assert!(
            !tags("10.54", &rising, None, None).contains(&Tag::Chased),
            "a cent under 99.5%"
        );
        // A flat range of 10.10 to 10.30 passes the first condition from 10.25 on and the second
        // from 10.302 on.
        let flat = six(|_| 10.20);
        assert!(
            !tags("10.30", &flat, None, None).contains(&Tag::Chased),
            "not 2% above the low"
        );
        assert!(
            tags("10.31", &flat, None, None).contains(&Tag::Chased),
            "2% above the low of 10.10 and near the high of 10.30"
        );
        // Five bars are too few to judge either.
        assert!(!tags("10.55", &rising[1..], None, None).contains(&Tag::Chased));

        // Counter-trend: the closes fall every bar by at least 1% from the first to the last.
        let falling = six(|i| 10.60 - i as f64 * 0.04);
        assert!(tags("10.30", &falling, None, None).contains(&Tag::AgainstTrend));
        assert!(
            tags("10.30", &falling, Some(px("10.31")), None).contains(&Tag::AgainstTrend),
            "under the point of control"
        );
        assert!(
            !tags("10.30", &falling, Some(px("10.30")), None).contains(&Tag::AgainstTrend),
            "not under it"
        );
        let shallow = six(|i| 10.60 - i as f64 * 0.01);
        assert!(
            !tags("10.30", &shallow, None, None).contains(&Tag::AgainstTrend),
            "under 1% over the bars"
        );
        let mut stalled = six(|i| 10.60 - i as f64 * 0.04);
        stalled[3].close = stalled[2].close;
        assert!(
            !tags("10.30", &stalled, None, None).contains(&Tag::AgainstTrend),
            "a bar that did not fall"
        );
        // Exactly 1% is enough: 10.00 down to 9.90 over six bars.
        let exact = six(|i| 10.00 - i as f64 * 0.02);
        assert!(
            tags("9.90", &exact, None, None).contains(&Tag::AgainstTrend),
            "1% in all"
        );

        // Averaging down: 3% under the cost of the position.
        assert!(
            tags("9.70", &[], None, Some("10.00")).contains(&Tag::AveragedDown),
            "exactly 3%"
        );
        assert!(!tags("9.71", &[], None, Some("10.00")).contains(&Tag::AveragedDown));
        assert!(
            !tags("9.70", &[], None, None).contains(&Tag::AveragedDown),
            "no position"
        );
        // The account's cost stands in for a position the lots do not know.
        let c = BuyCtx {
            account_cost: Some(px("10.00")),
            ..ctx(&[], &[])
        };
        assert!(tag_buy(&fill("600519", Side::Buy, "9.50", now), None, &c, &cfg).contains(&Tag::AveragedDown));

        // A bar that has not ended by the fill is not looked at.
        let mut late = six(|i| 10.30 + i as f64 * 0.04);
        late.push(bar(now + 5 * MINUTE, "20", "20", "20", "20"));
        assert!(
            tags("10.55", &late, None, None).contains(&Tag::Chased),
            "the forming bar is ignored"
        );

        // A kept stop: the fill is at or under the reference level, at most two bars after the price
        // fell through it.
        let level = px("10.00");
        let bars = vec![
            bar(at(10, 0), "10.20", "10.30", "10.10", "10.20"),
            bar(at(10, 5), "10.20", "10.20", "9.95", "10.00"),
            bar(at(10, 10), "10.00", "10.05", "9.90", "9.95"),
        ];
        let sell = |ts: u64, price: &str, level: Option<Price>| {
            let f = fill("600519", Side::Sell, price, ts);
            let c = SellCtx {
                bars: &bars,
                decisions: &[],
                level,
            };
            tag_sell(&f, &c, &cfg).contains(&Tag::KeptStop)
        };
        // The price fell through the level in the bar that ended 10:05.
        assert!(
            sell(at(10, 5) + 10 * MINUTE, "9.94", Some(level)),
            "10 minutes after the break"
        );
        assert!(
            !sell(at(10, 5) + 10 * MINUTE + 1_000_000, "9.94", Some(level)),
            "a second later"
        );
        assert!(sell(at(10, 12), "10.00", Some(level)), "at the level itself");
        assert!(!sell(at(10, 12), "10.01", Some(level)), "over the level");
        assert!(!sell(at(10, 12), "9.90", None), "without a level");
        // The bars never broke the level: the fall is the fill's own bar.
        let calm = vec![bar(at(10, 0), "10.20", "10.30", "10.10", "10.20")];
        let f = fill("600519", Side::Sell, "9.99", at(10, 7));
        let c = SellCtx {
            bars: &calm,
            decisions: &[],
            level: Some(px("10.00")),
        };
        assert!(tag_sell(&f, &c, &cfg).contains(&Tag::KeptStop), "no earlier break");
    }

    #[test]
    fn player_lots_pair_fifo_and_emit_followed_and_won_and_chased_and_lost_on_close() {
        let cfg = TagCfg::default();
        let mut book = PlayerBook::default();
        let sell_ctx = SellCtx {
            bars: &[],
            decisions: &[],
            level: None,
        };
        let tagged = |tag: Tag| BTreeSet::from([tag]);
        // Two lots: the first followed her, the second chased.
        book.lots.buy(
            &fill("600519", Side::Buy, "10.00", at(10, 0)),
            tagged(Tag::FollowedHer),
            None,
        );
        book.lots.buy(
            &fill("600519", Side::Buy, "12.00", at(10, 5)),
            tagged(Tag::Chased),
            None,
        );
        assert_eq!(book.lots.average_cost("600519"), Some(px("11.00")));

        // 50 shares sold at a gain: the first lot is not out, so no event.
        let mut f = fill("600519", Side::Sell, "11.00", at(11, 0));
        f.qty = 50;
        let (_, events) = book.on_sell(&f, &sell_ctx, &cfg);
        assert!(events.is_empty(), "{events:?}");
        // 50 more: the first lot closes with +1.00 a share and followed her.
        let (_, events) = book.on_sell(&f, &sell_ctx, &cfg);
        assert_eq!(events, [ParamEvent::PlayerFollowedAndWon]);
        // The second lot (bought at 12.00) closes at 11.00: it chased and lost.
        let f = fill("600519", Side::Sell, "11.00", at(11, 5));
        let (_, events) = book.on_sell(&f, &sell_ctx, &cfg);
        assert_eq!(events, [ParamEvent::PlayerChasedAndLost]);
        assert!(book.lots.lots().is_empty());

        // A lot that followed her and lost, and one that chased and won, make nothing.
        book.lots.buy(
            &fill("000001", Side::Buy, "10.00", at(10, 0)),
            tagged(Tag::FollowedHer),
            None,
        );
        book.lots.buy(
            &fill("000002", Side::Buy, "10.00", at(10, 0)),
            tagged(Tag::Chased),
            None,
        );
        let (_, a) = book.on_sell(&fill("000001", Side::Sell, "9.00", at(11, 0)), &sell_ctx, &cfg);
        let (_, b) = book.on_sell(&fill("000002", Side::Sell, "11.00", at(11, 0)), &sell_ctx, &cfg);
        assert!(a.is_empty() && b.is_empty());
        // A sale of a symbol the lots do not hold changes nothing.
        let (_, c) = book.on_sell(&fill("300750", Side::Sell, "11.00", at(11, 0)), &sell_ctx, &cfg);
        assert!(c.is_empty());
    }

    #[test]
    fn advice_followed_within_ten_minutes_gives_took_advice_once_per_advice() {
        let cfg = TagCfg::default();
        let mut book = PlayerBook::default();
        let words = "[建议 买 600519] 回踩价值区";
        assert_eq!(book.read_words(words, at(10, 0)), 1);
        let c = ctx(&[], &[]);
        // Nine minutes later the player buys it: advice taken. A second fill takes nothing.
        let (_, first) = book.on_buy(&fill("600519", Side::Buy, "10.00", at(10, 9)), &c, &cfg);
        let (_, second) = book.on_buy(&fill("600519", Side::Buy, "10.00", at(10, 9)), &c, &cfg);
        assert_eq!(first, [ParamEvent::PlayerTookAdvice]);
        assert!(second.is_empty());
        // After ten minutes it is too late, and the other direction does not take it.
        book.read_words("[建议 买 000001]", at(10, 0));
        let (_, late) = book.on_buy(&fill("000001", Side::Buy, "10.00", at(10, 11)), &c, &cfg);
        assert!(late.is_empty());
        book.read_words("[建议 卖 000002]", at(10, 0));
        let (_, wrong) = book.on_buy(&fill("000002", Side::Buy, "10.00", at(10, 1)), &c, &cfg);
        assert!(wrong.is_empty());
        // A sell after advice to sell takes it.
        let s = SellCtx {
            bars: &[],
            decisions: &[],
            level: None,
        };
        let (_, took) = book.on_sell(&fill("000002", Side::Sell, "10.00", at(10, 2)), &s, &cfg);
        assert_eq!(took, [ParamEvent::PlayerTookAdvice]);
    }

    #[test]
    fn a_warning_ignored_and_lost_gives_the_event_once() {
        let cfg = TagCfg::default();
        let mut book = PlayerBook::default();
        book.read_words("[警告 600519] 放量下杀", at(10, 0));
        let c = ctx(&[], &[]);
        let s = SellCtx {
            bars: &[],
            decisions: &[],
            level: None,
        };
        // Two buys within 30 minutes; both lots lose, the warning counts once.
        book.on_buy(&fill("600519", Side::Buy, "10.00", at(10, 20)), &c, &cfg);
        book.on_buy(&fill("600519", Side::Buy, "10.00", at(10, 29)), &c, &cfg);
        // A buy after the window is not under the warning.
        book.on_buy(&fill("600519", Side::Buy, "10.00", at(10, 31)), &c, &cfg);
        let mut f = fill("600519", Side::Sell, "9.00", at(11, 0));
        let (_, one) = book.on_sell(&f, &s, &cfg);
        let (_, two) = book.on_sell(&f, &s, &cfg);
        f.price = px("9.00");
        let (_, three) = book.on_sell(&f, &s, &cfg);
        assert_eq!(one, [ParamEvent::PlayerIgnoredWarningAndLost]);
        assert!(two.is_empty(), "the warning was counted: {two:?}");
        assert!(three.is_empty(), "no warning before that buy: {three:?}");
        // A warning ignored with a gain makes nothing.
        let mut gain = PlayerBook::default();
        gain.read_words("[警告 600519]", at(10, 0));
        gain.on_buy(&fill("600519", Side::Buy, "10.00", at(10, 5)), &c, &cfg);
        let (_, none) = gain.on_sell(&fill("600519", Side::Sell, "11.00", at(11, 0)), &s, &cfg);
        assert!(none.is_empty());
    }

    #[test]
    fn the_book_counts_tags_per_day_and_survives_a_reload() {
        let cfg = TagCfg::default();
        let mut book = PlayerBook::default();
        book.on_day(DAY);
        let decisions = [decision("buy", "600519", at(10, 0))];
        let c = ctx(&[], &decisions);
        book.on_buy(&fill("600519", Side::Buy, "10.00", at(10, 5)), &c, &cfg);
        book.on_buy(&fill("600519", Side::Buy, "10.00", at(10, 6)), &c, &cfg);
        assert_eq!(book.tags_today().get(&Tag::FollowedHer), Some(&2));
        book.read_words("[警告 000001]", at(10, 0));
        assert!(book.is_dirty());
        let text = book.to_json();
        let back = PlayerBook::from_json(&text).unwrap();
        assert_eq!(back.lots.lots(), book.lots.lots());
        assert_eq!(back.tags_today(), book.tags_today());
        assert_eq!(back.advice.items(), book.advice.items());
        assert!(!back.is_dirty());
        // Another day starts the count again; the lots stay.
        let mut next = back;
        next.on_day(DAY + 1);
        assert!(next.tags_today().is_empty());
        assert_eq!(next.lots.lots().len(), 2);
        // A file of another version, or one that is not JSON, is refused.
        assert!(PlayerBook::from_json("not json").is_err());
        assert!(PlayerBook::from_json(&text.replace("\"version\": 1", "\"version\": 9")).is_err());
    }
}
