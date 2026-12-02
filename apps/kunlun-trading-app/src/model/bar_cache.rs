//! The chart's 5-minute bars kept in memory between loads, so that going back to a symbol, a
//! reconnect, a retry or a larger window reads only the days not kept yet.
//!
//! **What is kept**: per symbol one run of calendar days, from its first to its last day
//! (`YYYYMMDD`, weekdays), with every bar the bar store gave for them: a day kept has all its bars,
//! a weekday without bars (a holiday, a suspension) is known to have none. Only days that have
//! closed are kept: [`CLOSE_MARGIN_US`] after the end of the day's last session (15:30 Shanghai
//! time), all their bars final ([`closed_through`]). The current trading day is always read from
//! the server, as are the days the bar store was still filling.
//!
//! **A load** ([`BarCache::plan`]) covers the days of the chart's [`LoadRequest`] ([`load_days`]):
//! the kept bars inside them are taken as they are, and only the days before or after the kept run
//! are read, as one range each ([`fetch_request`]); usually that is the current day alone, a page.
//! A load whose days are all kept reads nothing. A run that does not touch the load's days is not
//! used. The parts read and the kept bars make the load's answer together ([`combine`]): it fails
//! when a part fails, is cut off at its page limit when a part is, and holds every bar in order.
//!
//! **Keeping** ([`BarCache::store`]): only the answer of a load the chart took as a success is
//! kept, never a failed or retried one. When it had fewer days than asked for (the bar store has
//! no earlier bars, [`crate::model::chart::ChartState::exhausted`]) it is kept from its first day
//! with bars only, so that a later look for earlier bars still reads them from the server. A run
//! that overlaps or touches the symbol's kept run joins it, the bars just read winning; one apart
//! from it takes its place.
//!
//! **Limits**: at most `max_symbols` symbols (`KUNLUN_GUI_BAR_CACHE_SYMBOLS`, 0 keeps nothing) and
//! [`MAX_CACHED_BARS`] bars over all of them; the symbol used longest ago goes first. A logout
//! keeps everything for the next login to the same server; a login to another server forgets it.

use std::collections::HashMap;

use kunlun_client::common::data_query::{BarsResult, BARS_MAX_LIMIT};
use kunlun_client::common::market::MarketParams;
use kunlun_client::{BarItem, BarsCollection, BarsEnd, BarsRequest, ClientError};

use super::chart::{bar_day, day_date, day_number, weekdays_back, LoadRequest, TradingAxis, BARS_PER_DAY, PAGE_BARS};

/// Symbols kept unless configured.
pub const DEFAULT_CACHE_SYMBOLS: u16 = 100;

/// Most symbols that can be configured.
pub const MAX_CACHE_SYMBOLS: u16 = 1_000;

/// Most bars kept over all symbols (about 26 MB).
pub const MAX_CACHED_BARS: usize = 300_000;

/// How long after the end of a day's last session its bars count as final (microseconds):
/// 30 minutes.
pub const CLOSE_MARGIN_US: i64 = 30 * 60 * 1_000_000;

/// The weekday after `day` (`YYYYMMDD`), weekends skipped; `None` for an invalid day.
pub fn next_weekday(day: u32) -> Option<u32> {
    let params = MarketParams::cna_default();
    let mut date = day_date(day)?;
    for _ in 0..7 {
        date = date.succ_opt()?;
        if params.is_trading_weekday(date) {
            return Some(day_number(date));
        }
    }
    None
}

/// Weekdays from `first` to `last` (`YYYYMMDD`), both included; 0 when `last` is before `first`.
pub fn weekdays_between(first: u32, last: u32) -> u32 {
    let mut n = 0;
    let mut day = Some(first);
    while let Some(d) = day.filter(|d| *d <= last) {
        n += 1;
        day = next_weekday(d);
    }
    n
}

/// The first and the last day (`YYYYMMDD`) the chart's load `req` reads: the day alone for one day
/// without warm-up, else from the weekday its window and holiday slack reach back to
/// ([`LoadRequest::weekdays`]).
pub fn load_days(req: &LoadRequest) -> Option<(u32, u32)> {
    let first = weekdays_back(req.day, req.weekdays().saturating_sub(1))?;
    Some((first, req.day))
}

/// The request reading the bars of `symbol` from `first` to `last` (`YYYYMMDD`, both included),
/// forming bar included, with the pages it may take; `None` for an invalid day.
pub fn fetch_request(symbol: &str, first: u32, last: u32) -> Option<(BarsRequest, usize)> {
    let axis = TradingAxis::cna();
    let (from, _) = axis.day_range(first)?;
    let (_, to) = axis.day_range(last)?;
    let pages = (weekdays_between(first, last).max(1) as usize * BARS_PER_DAY).div_ceil(PAGE_BARS) + 1;
    Some((
        BarsRequest::cna_5m(symbol, from, to)
            .with_forming(true)
            .with_limit(BARS_MAX_LIMIT),
        pages,
    ))
}

/// The last day up to `last` (`YYYYMMDD`) that has closed at `now_us`: its last session ended
/// [`CLOSE_MARGIN_US`] before. `None` when none has since `first`.
pub fn closed_through(first: u32, last: u32, now_us: i64) -> Option<u32> {
    let axis = TradingAxis::cna();
    let mut day = last;
    while day >= first {
        let (_, end) = axis.day_range(day)?;
        if now_us >= end.saturating_add(CLOSE_MARGIN_US) {
            return Some(day);
        }
        day = weekdays_back(day, 1)?;
    }
    None
}

/// What a load takes from the kept bars and what it reads.
#[derive(Debug, Clone, PartialEq)]
pub struct CachePlan {
    /// The kept bars inside the load's days, in ascending end time
    pub cached: Vec<BarItem>,
    /// Ranges of days to read (first and last `YYYYMMDD`, both included), oldest first: none, one
    /// or two
    pub fetch: Vec<(u32, u32)>,
}

/// The answer of a load made of the kept bars `cached` and the answers of the parts read, in any
/// order: the first error or failed part when there is one (a cancelled part likewise), else every
/// bar in ascending end time, one per end time (a part read wins over a kept bar), cut off at its
/// page limit when a part was.
pub fn combine(
    cached: Vec<BarItem>,
    parts: Vec<Result<BarsCollection, ClientError>>,
) -> Result<BarsCollection, ClientError> {
    let mut read = Vec::with_capacity(parts.len());
    for part in parts {
        let part = part?;
        if matches!(part.end, BarsEnd::Failed | BarsEnd::Cancelled) {
            return Ok(part);
        }
        read.push(part);
    }
    let mut bars = cached;
    let (mut pages, mut end, mut next_cursor_us) = (0, BarsEnd::Complete, 0);
    for part in read {
        pages += part.pages;
        if part.end == BarsEnd::PageLimit {
            (end, next_cursor_us) = (BarsEnd::PageLimit, part.next_cursor_us);
        }
        bars.extend(part.bars);
    }
    // Stable: of two bars with one end time the later one (read) stays.
    bars.sort_by_key(|b| b.bar_end_us);
    let mut out: Vec<BarItem> = Vec::with_capacity(bars.len());
    for bar in bars {
        match out.last_mut() {
            Some(last) if last.bar_end_us == bar.bar_end_us => *last = bar,
            _ => out.push(bar),
        }
    }
    Ok(BarsCollection {
        bars: out,
        pages,
        end,
        result: BarsResult::Ok.as_u8(),
        reject_code: 0,
        next_cursor_us,
    })
}

/// The kept run of one symbol.
#[derive(Debug, Clone, PartialEq)]
struct Entry {
    /// First day kept (`YYYYMMDD`)
    first: u32,
    /// Last day kept (`YYYYMMDD`)
    last: u32,
    /// Every bar of those days, in ascending end time
    bars: Vec<BarItem>,
    /// When it was last used, on the cache's own clock
    used: u64,
}

impl Entry {
    /// The bars of the days from `first` to `last`.
    fn bars_in(&self, first: u32, last: u32) -> Vec<BarItem> {
        self.bars
            .iter()
            .filter(|b| (first..=last).contains(&bar_day(b.bar_end_us)))
            .cloned()
            .collect()
    }
}

/// The bars of closed days, per symbol (see the module documentation).
#[derive(Debug, Clone, PartialEq)]
pub struct BarCache {
    entries: HashMap<String, Entry>,
    max_symbols: usize,
    max_bars: usize,
    clock: u64,
}

impl Default for BarCache {
    fn default() -> Self {
        Self::new(usize::from(DEFAULT_CACHE_SYMBOLS))
    }
}

impl BarCache {
    /// A cache keeping at most `max_symbols` symbols (0: nothing) and [`MAX_CACHED_BARS`] bars.
    pub fn new(max_symbols: usize) -> Self {
        Self {
            entries: HashMap::new(),
            max_symbols,
            max_bars: MAX_CACHED_BARS,
            clock: 0,
        }
    }

    /// The same cache keeping at most `max_bars` bars over all symbols.
    #[cfg(test)]
    pub fn with_max_bars(mut self, max_bars: usize) -> Self {
        self.max_bars = max_bars;
        self
    }

    /// Whether anything is kept at all.
    pub fn is_on(&self) -> bool {
        self.max_symbols > 0
    }

    /// Forgets everything.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Symbols kept.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Bars kept over all symbols.
    pub fn bars(&self) -> usize {
        self.entries.values().map(|e| e.bars.len()).sum()
    }

    /// The days of `symbol` kept, first and last.
    pub fn kept(&self, symbol: &str) -> Option<(u32, u32)> {
        self.entries.get(symbol).map(|e| (e.first, e.last))
    }

    /// What a load of `symbol` over the days from `first` to `last` takes from the kept bars and
    /// what it reads (see the module documentation).
    pub fn plan(&mut self, symbol: &str, first: u32, last: u32) -> CachePlan {
        let whole = || CachePlan {
            cached: Vec::new(),
            fetch: vec![(first, last)],
        };
        self.clock += 1;
        let Some(e) = self.entries.get_mut(symbol) else {
            return whole();
        };
        if e.last < first || e.first > last {
            return whole();
        }
        e.used = self.clock;
        let mut fetch = Vec::new();
        if first < e.first {
            fetch.extend(weekdays_back(e.first, 1).filter(|d| *d >= first).map(|d| (first, d)));
        }
        if last > e.last {
            fetch.extend(next_weekday(e.last).filter(|d| *d <= last).map(|d| (d, last)));
        }
        CachePlan {
            cached: e.bars_in(first.max(e.first), last.min(e.last)),
            fetch,
        }
    }

    /// Keeps the answer `bars` of a load of `symbol` over the days from `first` to `last` that the
    /// chart took as a success at `now_us`; `short` when it had fewer days than asked for (see the
    /// module documentation).
    pub fn store(&mut self, symbol: &str, (first, last): (u32, u32), bars: &[BarItem], short: bool, now_us: i64) {
        if !self.is_on() {
            return;
        }
        let first = if short {
            match bars.first() {
                Some(b) => bar_day(b.bar_end_us).max(first),
                None => {
                    return;
                }
            }
        } else {
            first
        };
        let Some(mut last) = closed_through(first, last, now_us) else {
            return;
        };
        // A bar not final on a closed day: the bar store was behind; that day is read again.
        if let Some(open) = bars
            .iter()
            .find(|b| !b.is_final && (first..=last).contains(&bar_day(b.bar_end_us)))
        {
            match weekdays_back(bar_day(open.bar_end_us), 1) {
                Some(d) if d >= first => last = d,
                _ => {
                    return;
                }
            }
        }
        let fresh: Vec<BarItem> = bars
            .iter()
            .filter(|b| (first..=last).contains(&bar_day(b.bar_end_us)))
            .cloned()
            .collect();
        self.clock += 1;
        let used = self.clock;
        let joined = match self.entries.remove(symbol) {
            Some(old)
                if old.first <= next_weekday(last).unwrap_or(last)
                    && first <= next_weekday(old.last).unwrap_or(old.last) =>
            {
                let mut bars: Vec<BarItem> = old
                    .bars
                    .into_iter()
                    .filter(|b| !(first..=last).contains(&bar_day(b.bar_end_us)))
                    .chain(fresh)
                    .collect();
                bars.sort_by_key(|b| b.bar_end_us);
                Entry {
                    first: old.first.min(first),
                    last: old.last.max(last),
                    bars,
                    used,
                }
            }
            _ => Entry {
                first,
                last,
                bars: fresh,
                used,
            },
        };
        self.entries.insert(symbol.to_string(), joined);
        self.evict(symbol);
    }

    /// Drops the symbols used longest ago, `keep` last, until the limits hold.
    fn evict(&mut self, keep: &str) {
        while self.entries.len() > self.max_symbols || self.bars() > self.max_bars {
            let oldest = self
                .entries
                .iter()
                .filter(|(s, _)| s.as_str() != keep || self.entries.len() == 1)
                .min_by_key(|(_, e)| e.used)
                .map(|(s, _)| s.clone());
            match oldest {
                Some(s) => {
                    self.entries.remove(&s);
                }
                None => {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use kunlun_client::{market_local_to_utc, Market, Price};

    use super::*;

    /// `hh:mm` Shanghai time of `day` (`YYYYMMDD`) in unix microseconds.
    fn at(day: u32, hh: u32, mm: u32) -> i64 {
        let date = day_date(day).unwrap();
        market_local_to_utc(Market::CnA, date.and_hms_opt(hh, mm, 0).unwrap()).unwrap()
    }

    /// The final bars ending at 09:35, 11:30 and 15:00 of `day`.
    fn day_bars(day: u32) -> Vec<BarItem> {
        [(9, 35), (11, 30), (15, 0)]
            .map(|(h, m)| bar(at(day, h, m), true))
            .to_vec()
    }

    fn bar(end: i64, is_final: bool) -> BarItem {
        let p = Price::new(1_000, 2).unwrap();
        BarItem {
            bar_end_us: end,
            open: p,
            high: p,
            low: p,
            close: p,
            volume: 100,
            is_final,
        }
    }

    fn days(bars: &[BarItem]) -> Vec<u32> {
        let mut d: Vec<u32> = bars.iter().map(|b| bar_day(b.bar_end_us)).collect();
        d.dedup();
        d
    }

    fn collection(bars: Vec<BarItem>, end: BarsEnd) -> BarsCollection {
        BarsCollection {
            bars,
            pages: 1,
            end,
            result: BarsResult::Ok.as_u8(),
            reject_code: 0,
            next_cursor_us: 0,
        }
    }

    #[test]
    fn days_step_over_weekends() {
        assert_eq!(next_weekday(20_261_113), Some(20_261_116), "Friday to Monday");
        assert_eq!(next_weekday(20_261_111), Some(20_261_112));
        assert_eq!(weekdays_between(20_261_109, 20_261_113), 5);
        assert_eq!(weekdays_between(20_261_113, 20_261_116), 2);
        assert_eq!(weekdays_between(20_261_116, 20_261_113), 0);
        // One day without warm-up is the day itself; more reach back over the weekdays.
        let req = LoadRequest {
            symbol: "600519".into(),
            day: 20_261_113,
            days: 1,
            warmup: 0,
        };
        assert_eq!(load_days(&req), Some((20_261_113, 20_261_113)));
        let req = LoadRequest {
            days: 3,
            warmup: 2,
            ..req
        };
        assert_eq!(
            load_days(&req),
            Some((weekdays_back(20_261_113, req.weekdays() - 1).unwrap(), 20_261_113))
        );
        let (r, pages) = fetch_request("600519", 20_261_112, 20_261_113).unwrap();
        assert_eq!(
            (r.from_us, r.to_us, r.include_forming, r.limit, pages),
            (at(20_261_112, 9, 30), at(20_261_113, 15, 0), true, BARS_MAX_LIMIT, 2)
        );
    }

    #[test]
    fn a_day_closes_half_an_hour_after_its_last_session() {
        let (mon, fri) = (20_261_109, 20_261_113);
        assert_eq!(closed_through(mon, fri, at(fri, 15, 29)), Some(20_261_112));
        assert_eq!(closed_through(mon, fri, at(fri, 15, 30)), Some(fri));
        assert_eq!(closed_through(fri, fri, at(fri, 10, 0)), None);
        // At the weekend Friday has closed.
        assert_eq!(closed_through(mon, fri, at(20_261_114, 9, 0)), Some(fri));
    }

    #[test]
    fn a_load_reads_only_the_days_not_kept() {
        let (mon, thu, fri) = (20_261_109, 20_261_112, 20_261_113);
        let mut c = BarCache::default();
        // Nothing kept: the whole range.
        assert_eq!(
            c.plan("600519", mon, fri),
            CachePlan {
                cached: vec![],
                fetch: vec![(mon, fri)]
            }
        );
        // Friday 10:00: Monday to Thursday are kept, Friday is not.
        let all: Vec<BarItem> = [mon, 20_261_110, 20_261_111, thu]
            .into_iter()
            .flat_map(day_bars)
            .chain([bar(at(fri, 9, 35), true), bar(at(fri, 9, 40), false)])
            .collect();
        c.store("600519", (mon, fri), &all, false, at(fri, 10, 0));
        assert_eq!(c.kept("600519"), Some((mon, thu)));
        assert_eq!(c.bars(), 12);
        let p = c.plan("600519", mon, fri);
        assert_eq!(
            (days(&p.cached), p.fetch),
            (vec![mon, 20_261_110, 20_261_111, thu], vec![(fri, fri)])
        );
        // A larger window reads the days before as well.
        let p = c.plan("600519", 20_261_102, fri);
        assert_eq!(p.fetch, vec![(20_261_102, 20_261_106), (fri, fri)]);
        // All kept: nothing to read; another symbol reads everything.
        assert!(c.plan("600519", 20_261_110, thu).fetch.is_empty());
        assert_eq!(c.plan("000001", mon, fri).fetch, vec![(mon, fri)]);
        // A run apart from the load is not used.
        assert_eq!(
            c.plan("600519", 20_261_116, 20_261_117).fetch,
            vec![(20_261_116, 20_261_117)]
        );
    }

    #[test]
    fn runs_join_and_short_or_unfinished_loads_keep_less() {
        let (mon, wed, fri) = (20_261_109, 20_261_111, 20_261_113);
        let next_mon = 20_261_116;
        let mut c = BarCache::default();
        c.store(
            "600519",
            (mon, wed),
            &[mon, 20_261_110, wed]
                .into_iter()
                .flat_map(day_bars)
                .collect::<Vec<_>>(),
            false,
            at(fri, 16, 0),
        );
        // Thursday and Friday touch the run: one run.
        c.store(
            "600519",
            (20_261_112, fri),
            &[20_261_112, fri].into_iter().flat_map(day_bars).collect::<Vec<_>>(),
            false,
            at(fri, 16, 0),
        );
        assert_eq!((c.kept("600519"), c.bars()), (Some((mon, fri)), 15));
        // A run apart replaces it.
        c.store(
            "600519",
            (20_261_123, 20_261_124),
            &day_bars(20_261_124),
            false,
            at(20_261_125, 9, 0),
        );
        assert_eq!(
            c.kept("600519"),
            Some((20_261_123, 20_261_124)),
            "a weekday without bars is kept as known"
        );
        // A short load keeps from its first day with bars; without bars nothing.
        let mut c = BarCache::default();
        c.store(
            "600519",
            (mon, fri),
            &[wed, fri].into_iter().flat_map(day_bars).collect::<Vec<_>>(),
            true,
            at(next_mon, 9, 0),
        );
        assert_eq!(c.kept("600519"), Some((wed, fri)));
        assert_eq!(
            c.plan("600519", mon, fri).fetch,
            vec![(mon, 20_261_110)],
            "earlier days are read again"
        );
        c.store("000001", (mon, fri), &[], true, at(next_mon, 9, 0));
        assert_eq!(c.kept("000001"), None);
        // A closed day with a bar not final ends the run before it.
        let mut bars: Vec<BarItem> = [mon, 20_261_110, wed].into_iter().flat_map(day_bars).collect();
        bars[4].is_final = false;
        c.store("600036", (mon, wed), &bars, false, at(fri, 9, 0));
        assert_eq!(c.kept("600036"), Some((mon, mon)));
        // Switched off: nothing kept.
        let mut off = BarCache::new(0);
        off.store("600519", (mon, wed), &day_bars(mon), false, at(fri, 9, 0));
        assert!(!off.is_on() && off.len() == 0);
        c.clear();
        assert_eq!(c.len(), 0);
    }

    #[test]
    fn the_symbol_used_longest_ago_goes_first() {
        let (mon, fri) = (20_261_109, 20_261_113);
        let now = at(fri, 16, 0);
        let mut c = BarCache::new(2);
        c.store("A", (mon, mon), &day_bars(mon), false, now);
        c.store("B", (mon, mon), &day_bars(mon), false, now);
        c.plan("A", mon, mon);
        c.store("C", (mon, mon), &day_bars(mon), false, now);
        assert_eq!(
            (c.kept("A").is_some(), c.kept("B").is_some(), c.kept("C").is_some()),
            (true, false, true)
        );
        // The bar limit as well; the symbol just kept stays.
        let mut c = BarCache::new(10).with_max_bars(5);
        c.store("A", (mon, mon), &day_bars(mon), false, now);
        c.store("B", (mon, mon), &day_bars(mon), false, now);
        assert_eq!((c.kept("A"), c.kept("B").is_some(), c.bars()), (None, true, 3));
    }

    #[test]
    fn parts_and_kept_bars_make_one_answer() {
        let (thu, fri) = (20_261_112, 20_261_113);
        let kept = day_bars(thu);
        let read = collection(
            vec![bar(at(fri, 9, 35), true), bar(at(fri, 9, 40), false)],
            BarsEnd::Complete,
        );
        let c = combine(kept.clone(), vec![Ok(read.clone())]).unwrap();
        assert_eq!(
            (c.bars.len(), c.pages, c.end, c.result),
            (5, 1, BarsEnd::Complete, BarsResult::Ok.as_u8())
        );
        assert!(c.bars.windows(2).all(|w| w[0].bar_end_us < w[1].bar_end_us));
        // Nothing read: the kept bars alone.
        let c = combine(kept.clone(), vec![]).unwrap();
        assert_eq!((c.bars, c.pages, c.end), (kept.clone(), 0, BarsEnd::Complete));
        // A part read wins over a kept bar of the same end.
        let newer = BarItem {
            volume: 999,
            ..kept[2].clone()
        };
        let c = combine(
            kept.clone(),
            vec![Ok(collection(vec![newer.clone()], BarsEnd::Complete))],
        )
        .unwrap();
        assert_eq!((c.bars.len(), c.bars[2].volume), (3, 999));
        // A page limit cuts the whole off; a failure or an error is the answer.
        let c = combine(
            kept.clone(),
            vec![
                Ok(read.clone()),
                Ok(BarsCollection {
                    next_cursor_us: 7,
                    ..collection(vec![], BarsEnd::PageLimit)
                }),
            ],
        )
        .unwrap();
        assert_eq!((c.end, c.next_cursor_us, c.pages), (BarsEnd::PageLimit, 7, 2));
        let failed = BarsCollection {
            result: 3,
            reject_code: 6001,
            ..collection(vec![], BarsEnd::Failed)
        };
        assert_eq!(
            combine(kept.clone(), vec![Ok(read.clone()), Ok(failed.clone())]).unwrap(),
            failed
        );
        assert!(matches!(
            combine(kept, vec![Ok(read), Err(ClientError::Closed)]),
            Err(ClientError::Closed)
        ));
    }
}
