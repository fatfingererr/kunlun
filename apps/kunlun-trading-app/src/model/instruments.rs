//! The daily A-share instrument master (商品档) as the window holds and uses it.
//!
//! kunlun-quote builds the master every trading day before the open, and the gateway pages it to
//! the App (`0x23`/`0xA4`). The App holds it in memory ([`InstrumentBook`]); a logout keeps it for
//! the next login to the same server, whatever its account, which shows its names at once and
//! reads it again (some 300 KB). Without it, or
//! from a server that does not provide it (`4004`), every place shows codes alone, as it does for
//! FX symbols, and nothing else changes.
//!
//! # Kept on this computer
//!
//! The codes, names and industries of every complete master read are also saved, for the next run
//! ([`super::instrument_store`]). The first login of a run, and a login to another server, start
//! with them ([`InstrumentBook::from_saved`]), so names show and the code field's search works
//! during the seconds until the server's master is read, or while it cannot be read. What is
//! saved is the day's master without its day: no previous close, no price limits, no trading status
//! and no flags. So while the book holds it:
//!
//! - [`InstrumentBook::held`] is `None`: the first reading reads the whole master, whatever
//!   version was saved;
//! - [`InstrumentBook::prices_current`] is false: neither the price hints nor the plan's previous
//!   close use it ([`price_hints`], [`base_price`]);
//! - a code it does not list is [`Lookup::NoMaster`], not [`Lookup::NotListed`]: it may have been
//!   listed since;
//! - the status bar says `5223 个商品 (更新中)` instead of `(最新)`.
//!
//! The server's master takes its place once read; a failed reading keeps it; `4004` forgets it
//! with everything else.
//!
//! # Industries
//!
//! Each row names the industry of its share, which the finder sorts by ([`super::instrument_finder`]).
//! A row that names none (a server that does not send them, a share the server has not classified
//! yet) keeps the one the master held before had for its code, also one kept on this computer.
//!
//! # Reading
//!
//! A reading runs on its own thread ([`crate::bridge::PendingInstruments`]): it asks for the head
//! (the first page with one row: the newest ready day, its revision and how today stands) and reads
//! the whole master only when the head names another day or revision than the one held. A master
//! read only in part is not taken; the one held stays ([`InstrumentBook::apply`]).
//!
//! [`InstrumentSchedule`] says when a reading is due, in Shanghai time:
//!
//! | Occasion | Reading |
//! |---|---|
//! | the login, also after a reconnect | at once |
//! | 08:10 | once a day while logged in at that time; a login after 08:10 waits for the next day's |
//! | the market notice of a new version (kind 6) not held | at once, or right after the running reading |
//! | a click on the status bar's instrument count | at once, or right after the running reading |
//! | today's master not ready (the server's newest day before today, or today being fetched), or a reading that failed | again 2 minutes later, from 08:10 until 15:00 |
//! | today's master ready, today's fetch given up (`failed`), not a trading day | nothing more until one of the occasions above |
//! | `4004`: the server does not provide the master | nothing more until the next login |
//!
//! A new Shanghai day reads nothing by itself, since today's master is not built before 08:00: the
//! master held becomes the previous day's, and 08:10 reads today's.
//!
//! # Today
//!
//! While the master held is not today's and today is a trading day, names, boards and flags still
//! apply but the previous close and the price limits are those of an earlier day:
//! [`InstrumentBook::prices_current`] is false, the new order form does not warn of a price outside
//! them ([`price_hints`]), and the status bar says `今日未更新`.
//!
//! # Search
//!
//! [`InstrumentBook::search`] finds what the new order form's code field suggests: digits match
//! code prefixes; text with a character outside ASCII matches inside names (spaces ignored,
//! full-width letters and digits as their ASCII ones, upper and lower case alike), names that start
//! with the text first. At most [`MAX_SUGGESTIONS`], each group in code order, and before them the
//! matches the caller prefers ([`InstrumentBook::search_preferring`]). Other ASCII text (an
//! FX pair, say) suggests nothing; names are not searched by pinyin.

use kunlun_client::{
    instrument_label, today_status, ClientError, DayStatus, Flags, InstrumentItem, InstrumentSet, InstrumentsPage,
    InstrumentsResult, LimitSource, Price, TodayStatus,
};

use super::positions::shanghai_midnight_us;

/// Suggestions the code field lists at most.
pub const MAX_SUGGESTIONS: usize = 20;

/// Wait before a reading that left today's master not ready is repeated.
pub const RETRY_US: u64 = 120_000_000;

const MINUTE_US: u64 = 60_000_000;

/// Microseconds in a day.
const DAY_US: u64 = 1_440 * MINUTE_US;

/// When, after Shanghai midnight, the master is read again every day: 08:10.
pub const REFRESH_AT_US: u64 = (8 * 60 + 10) * MINUTE_US;

/// Until when, after Shanghai midnight, a master not ready is asked for again: 15:00.
pub const RETRY_UNTIL_US: u64 = 15 * 60 * MINUTE_US;

/// What one reading brought: the head, and the whole master when the head named a version other
/// than the one held.
#[derive(Debug, Clone)]
pub struct InstrumentFetch {
    /// The first page with one row
    pub head: InstrumentsPage,
    /// The master read after the head, complete or not
    pub set: Option<InstrumentSet>,
}

/// What a reading's result asks of the schedule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Nothing until the next 08:10, notice, click or login
    Done,
    /// Again in [`RETRY_US`], from 08:10 until 15:00
    Retry,
    /// The server does not provide the master: nothing more until the next login
    Stop,
}

/// Why the last reading brought nothing new.
#[derive(Debug, Clone)]
pub enum Failure {
    /// A page was answered with this result, or rejected with this code
    Answer {
        /// [`InstrumentsResult`] code
        result: u8,
        /// Reject code, 0 when the page was answered
        reject_code: u16,
    },
    /// The master was read only in part
    Partial,
    /// The request failed (the connection, a timeout)
    Error(ClientError),
}

/// The instrument master held, with what the server last said about today.
#[derive(Debug, Clone, Default)]
pub struct InstrumentBook {
    /// The master held: a complete reading
    set: Option<InstrumentSet>,
    /// The names of `set` as the search compares them, in the order of its rows
    keys: Vec<String>,
    /// The server's newest day and its state, from the last answer
    latest: Option<(u32, Option<DayStatus>)>,
    /// The server does not provide the master
    not_served: bool,
    /// Why the last reading brought nothing new
    failure: Option<Failure>,
    /// When the master held was saved on this computer, while it is the one kept there
    /// ([`InstrumentBook::from_saved`]); `None` for a master the server gave in this run
    saved_us: Option<u64>,
}

/// What the instrument master says about a code of the new order form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lookup<'a> {
    /// No master is held
    NoMaster,
    /// The master does not list the code
    NotListed,
    /// The master's row of the code
    Found(&'a InstrumentItem),
}

impl InstrumentBook {
    /// A book holding `set`, the codes and names kept on this computer at `saved_us`
    /// ([`super::instrument_store::SavedMaster::into_set`]), until the server's master is read
    /// (see the module documentation).
    pub fn from_saved(set: InstrumentSet, saved_us: u64) -> Self {
        let mut book = InstrumentBook {
            saved_us: Some(saved_us),
            ..InstrumentBook::default()
        };
        book.hold(set);
        book
    }

    /// Holds `set`, with the names the search compares; its rows without an industry take the one of
    /// the master held before.
    fn hold(&mut self, mut set: InstrumentSet) {
        if let Some(before) = &self.set {
            for row in set.items.iter_mut().filter(|r| r.industry.is_none()) {
                row.industry = before.get(&row.symbol).and_then(|r| r.industry.clone());
            }
        }
        self.keys = set.items.iter().map(|r| search_key(&r.name)).collect();
        self.set = Some(set);
    }

    /// When the master held was saved on this computer, while it is the one kept there; `None`
    /// for one the server gave in this run, and without a master.
    pub fn saved_us(&self) -> Option<u64> {
        self.saved_us.filter(|_| self.set.is_some())
    }

    /// The master held.
    pub fn set(&self) -> Option<&InstrumentSet> {
        self.set.as_ref()
    }

    /// Whether the server does not provide the master (it answered `4004`).
    pub fn not_served(&self) -> bool {
        self.not_served
    }

    /// Why the last reading brought nothing new.
    pub fn failure(&self) -> Option<&Failure> {
        self.failure.as_ref()
    }

    /// The end of a session: the master held and the day it is of stay for the next login to the
    /// same server, which reads it again as usual; whether the server provides it and why its last
    /// reading failed are the session's and go.
    pub fn end_session(&mut self) {
        self.not_served = false;
        self.failure = None;
    }

    /// The server's newest day and its state, as last answered.
    pub fn latest(&self) -> Option<(u32, Option<DayStatus>)> {
        self.latest
    }

    /// `(trading_day, rev)` of the master held; `None` while it is the one kept on this computer,
    /// so that the server's is read whole.
    pub fn held(&self) -> Option<(u32, u32)> {
        if self.saved_us.is_some() {
            return None;
        }
        self.set.as_ref().map(|s| (s.trading_day, s.rev))
    }

    /// The master's row of `symbol`.
    pub fn get(&self, symbol: &str) -> Option<&InstrumentItem> {
        self.set.as_ref()?.get(symbol)
    }

    /// The short name of `symbol`.
    pub fn name(&self, symbol: &str) -> Option<&str> {
        self.get(symbol).map(|r| r.name.as_str())
    }

    /// `贵州茅台 (600519)`: the text of `symbol` where its code and name show together; the code
    /// alone when the master has no name for it (none held, not listed, an FX symbol).
    pub fn label(&self, symbol: &str) -> String {
        instrument_label(symbol, self.name(symbol))
    }

    /// What the master says about the A-share `code`. The one kept on this computer does not say
    /// a code is not listed: it may have been listed since.
    pub fn lookup(&self, code: &str) -> Lookup<'_> {
        let missing = if self.saved_us.is_some() {
            Lookup::NoMaster
        } else {
            Lookup::NotListed
        };
        match &self.set {
            None => Lookup::NoMaster,
            Some(set) => set.get(code).map_or(missing, Lookup::Found),
        }
    }

    /// How today (`YYYYMMDD`, Shanghai) stands by the server's last answer.
    pub fn today_status(&self, today: u32) -> Option<TodayStatus> {
        self.latest.map(|(day, status)| today_status(day, status, today))
    }

    /// Whether the previous close and the limits of the master held apply to `today`: the master is
    /// today's, or today is not a trading day. Never for the one kept on this computer, which has
    /// neither.
    pub fn prices_current(&self, today: u32) -> bool {
        self.saved_us.is_none()
            && self
                .set
                .as_ref()
                .is_some_and(|s| s.trading_day == today || self.today_status(today) == Some(TodayStatus::NonTrading))
    }

    /// The instruments the code field suggests for `query` (see the module documentation).
    pub fn search(&self, query: &str) -> Vec<&InstrumentItem> {
        self.search_preferring(query, &|_| false)
    }

    /// [`InstrumentBook::search`] with the matches whose code is `preferred` before the others.
    pub fn search_preferring(&self, query: &str, preferred: &dyn Fn(&str) -> bool) -> Vec<&InstrumentItem> {
        let Some(set) = &self.set else {
            return Vec::new();
        };
        let q = query.trim();
        if q.is_empty() {
            return Vec::new();
        }
        // The matches by rank: preferred, then those that start with the text, then the rest.
        let mut ranks: [Vec<&InstrumentItem>; 3] = Default::default();
        let mut take = |rank: usize, item| {
            if ranks[rank].len() < MAX_SUGGESTIONS {
                ranks[rank].push(item);
            }
        };
        if q.bytes().all(|b| b.is_ascii_digit()) {
            // The rows are in code order: the codes with the prefix follow each other.
            let start = set.items.partition_point(|r| r.symbol.as_str() < q);
            for item in set.items[start..].iter().take_while(|r| r.symbol.starts_with(q)) {
                take(usize::from(!preferred(&item.symbol)), item);
            }
        } else {
            let key = search_key(q);
            if q.is_ascii() || key.is_empty() {
                return Vec::new();
            }
            for (item, name) in set.items.iter().zip(&self.keys).filter(|(_, n)| n.contains(&key)) {
                let rank = if preferred(&item.symbol) {
                    0
                } else if name.starts_with(&key) {
                    1
                } else {
                    2
                };
                take(rank, item);
            }
        }
        let mut found = ranks.concat();
        found.truncate(MAX_SUGGESTIONS);
        found
    }

    /// Takes a reading's `result` on `today` (`YYYYMMDD`, Shanghai) and says what the schedule does
    /// next. A complete master replaces the one held, also the one kept on this computer; a failed
    /// or partial reading keeps it and names why; `4004` forgets everything and says the server does
    /// not provide the master.
    pub fn apply(&mut self, result: Result<InstrumentFetch, ClientError>, today: u32) -> Next {
        let fetch = match result {
            Ok(f) => f,
            Err(e) => {
                self.failure = Some(Failure::Error(e));
                return Next::Retry;
            }
        };
        let head = fetch.head;
        if head.not_served() || fetch.set.as_ref().is_some_and(InstrumentSet::not_served) {
            *self = InstrumentBook {
                not_served: true,
                ..InstrumentBook::default()
            };
            return Next::Stop;
        }
        self.not_served = false;
        let answered = head.reject_code == 0
            && matches!(
                head.instruments_result(),
                Some(InstrumentsResult::Ok | InstrumentsResult::NotFound)
            );
        if !answered {
            self.failure = Some(Failure::Answer {
                result: head.result,
                reject_code: head.reject_code,
            });
            return Next::Retry;
        }
        self.latest = Some((head.latest_day, head.latest_status()));
        if let Some(set) = fetch.set {
            if !set.is_complete() {
                self.failure = Some(if set.reject_code == 0 && set.result == InstrumentsResult::Ok.as_u8() {
                    Failure::Partial
                } else {
                    Failure::Answer {
                        result: set.result,
                        reject_code: set.reject_code,
                    }
                });
                return Next::Retry;
            }
            self.latest = Some((set.latest_day, set.latest_status));
            self.saved_us = None;
            self.hold(set);
        }
        self.failure = None;
        match self.today_status(today) {
            Some(TodayStatus::NotStarted | TodayStatus::Pending) => Next::Retry,
            _ => Next::Done,
        }
    }
}

/// A name or a query as the search compares them: spaces dropped, full-width ASCII forms turned into
/// ASCII, letters in upper case.
pub fn search_key(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| match u32::from(c) {
            0xFF01..=0xFF5E => char::from_u32(u32::from(c) - 0xFEE0).unwrap_or(c),
            _ => c,
        })
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// `11/12` of a day `YYYYMMDD`.
pub fn month_day(day: u32) -> String {
    format!("{:02}/{:02}", (day / 100) % 100, day % 100)
}

/// The previous close and the price limits of a listed A-share symbol, and whether the price typed
/// lies outside them (the new order form warns of that alone).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PriceHints {
    /// The base price of the day (the previous close, the reference price on an ex-date)
    pub prev_close: Option<Price>,
    /// The upper and lower limit; `None` without a limit today
    pub limits: Option<(Price, Price)>,
    /// The limits were computed by kunlun before the open, not taken from the exchange
    pub computed: bool,
    /// The price typed is above the upper or below the lower limit
    pub outside: bool,
}

/// The price hints of `symbol` with the limit price typed (`price`) on `today`; `None` without a
/// master, for a symbol it does not list, and while its prices are not today's
/// ([`InstrumentBook::prices_current`]). They only inform: nothing blocks an order.
pub fn price_hints(book: &InstrumentBook, symbol: &str, price: Option<Price>, today: u32) -> Option<PriceHints> {
    if !book.prices_current(today) {
        return None;
    }
    let set = book.set()?;
    let item = set.get(symbol)?;
    let limits = match (set.price(item.limit_up_m), set.price(item.limit_down_m)) {
        (Some(up), Some(down)) if !item.flags.contains(Flags::NO_LIMIT) => Some((up, down)),
        _ => None,
    };
    let outside = match (limits, price) {
        (Some((up, down)), Some(p)) => p.cmp_value(&up).is_gt() || p.cmp_value(&down).is_lt(),
        _ => false,
    };
    let computed = limits.is_some() && item.limit_source() == Some(LimitSource::Computed);
    Some(PriceHints {
        prev_close: set.price(item.prev_close_m),
        limits,
        computed,
        outside,
    })
}

/// The trading day of the master held and the base price it gives `symbol` for that day (the
/// previous close, the reference price on an ex-date); `None` without a master, with the one kept
/// on this computer, for a symbol it does not list, or without a base price. The plan's price takes it for that day only
/// ([`super::plan_price`]).
pub fn base_price(book: &InstrumentBook, symbol: &str) -> Option<(u32, Price)> {
    if book.saved_us().is_some() {
        return None;
    }
    let set = book.set()?;
    let item = set.get(symbol)?;
    Some((set.trading_day, set.price(item.prev_close_m)?))
}

/// The first 08:10 Shanghai after `now_us`.
pub fn next_refresh(now_us: u64) -> Option<u64> {
    let at = shanghai_midnight_us(now_us)? + REFRESH_AT_US;
    Some(if at > now_us { at } else { at + DAY_US })
}

/// When a reading at `now_us` that left today's master not ready is repeated: [`RETRY_US`] later
/// while that is from 08:10 to 15:00 of the same Shanghai day; `None` otherwise (08:10 reads it).
pub fn retry_at(now_us: u64) -> Option<u64> {
    let midnight = shanghai_midnight_us(now_us)?;
    let at = now_us + RETRY_US;
    (now_us >= midnight + REFRESH_AT_US && at <= midnight + RETRY_UNTIL_US).then_some(at)
}

/// When the instrument master is read (see the module documentation). Nothing is read while not
/// logged in: the window only asks while it holds a session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstrumentSchedule {
    /// A reading is due at this time (unix microseconds)
    due_us: Option<u64>,
    /// The next 08:10 Shanghai the master is read again at
    refresh_us: Option<u64>,
    /// A reading runs
    running: bool,
    /// Read again as soon as the running reading ends
    again: bool,
    /// The server does not provide the master: nothing is read until the next login
    stopped: bool,
}

impl InstrumentSchedule {
    /// Logged in (also after a reconnect) at `now_us`: a reading is due at once, and the next
    /// 08:10 after it is planned.
    pub fn on_logged_in(&mut self, now_us: u64) {
        self.stopped = false;
        self.due_us = Some(now_us);
        self.refresh_us = next_refresh(now_us);
    }

    /// The market notice of a version not held came at `now_us`: read at once, or right after the
    /// running reading.
    pub fn on_notice(&mut self, now_us: u64) {
        if self.stopped {
            return;
        }
        self.read_soon(now_us);
    }

    /// The status bar's `商品档` was clicked at `now_us`: read at once, or right after the running
    /// reading, also from a server that did not provide the master before.
    pub fn reload(&mut self, now_us: u64) {
        self.stopped = false;
        self.read_soon(now_us);
    }

    fn read_soon(&mut self, now_us: u64) {
        if self.running {
            self.again = true;
        } else {
            self.due_us = Some(now_us);
        }
    }

    /// Whether a reading is due at `now_us`.
    pub fn due(&self, now_us: u64) -> bool {
        !self.running
            && !self.stopped
            && [self.due_us, self.refresh_us]
                .into_iter()
                .flatten()
                .any(|at| at <= now_us)
    }

    /// Whether a reading runs.
    pub fn running(&self) -> bool {
        self.running
    }

    /// A reading started at `now_us`; a passed 08:10 moves to the next day's.
    pub fn on_started(&mut self, now_us: u64) {
        self.running = true;
        self.due_us = None;
        if self.refresh_us.is_some_and(|at| at <= now_us) {
            self.refresh_us = next_refresh(now_us);
        }
    }

    /// The running reading ended at `now_us` asking for `next`.
    pub fn on_finished(&mut self, next: Next, now_us: u64) {
        self.running = false;
        match next {
            Next::Stop => {
                self.stopped = true;
                self.again = false;
                self.due_us = None;
                return;
            }
            Next::Retry => self.due_us = retry_at(now_us),
            Next::Done => self.due_us = None,
        }
        if self.again {
            self.again = false;
            self.due_us = Some(now_us);
        }
    }

    /// Microseconds from `now_us` until the next reading is due; `None` while one runs (its end
    /// wakes the window), after `4004`, or with nothing planned.
    pub fn next_wake(&self, now_us: u64) -> Option<u64> {
        if self.running || self.stopped {
            return None;
        }
        [self.due_us, self.refresh_us]
            .into_iter()
            .flatten()
            .min()
            .map(|at| at.saturating_sub(now_us))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use kunlun_client::{Market, RejectCode};

    use super::*;

    /// A book without a master, for the rows of the tabs' tests.
    pub(crate) static NO_INSTRUMENTS: InstrumentBook = InstrumentBook {
        set: None,
        keys: Vec::new(),
        latest: None,
        not_served: false,
        failure: None,
        saved_us: None,
    };

    /// 2026-11-12 (a Thursday) 00:00 Shanghai.
    pub(crate) const D12: u64 = 1_794_412_800_000_000;
    pub(crate) const DAY: u32 = 20_261_112;

    /// `h:m` Shanghai on 2026-11-12, plus `days`.
    pub(crate) fn at(days: u64, h: u64, m: u64) -> u64 {
        D12 + days * DAY_US + (h * 60 + m) * MINUTE_US
    }

    /// A share of the SSE main board at 1700.00 with limits 1870.00 and 1530.00 from the exchange.
    pub(crate) fn item(symbol: &str, name: &str) -> InstrumentItem {
        InstrumentItem {
            symbol: symbol.into(),
            exchange: 1,
            board: 1,
            status: 1,
            flags: Flags::NONE,
            limit_source: LimitSource::Source.as_u8(),
            limit_pct: 10,
            name: name.into(),
            prev_close_m: Some(170_000),
            limit_up_m: Some(187_000),
            limit_down_m: Some(153_000),
            min_qty: 100,
            qty_step: 100,
            list_date: 20_010_827,
            industry: None,
        }
    }

    /// Shares with realistic names: full-width letters, double spaces, prefixes and suffixes.
    pub(crate) fn items() -> Vec<InstrumentItem> {
        vec![
            item("600519", "贵州茅台"),
            item("000002", "万  科Ａ"),
            item("000001", "平安银行"),
            item("600000", "浦发银行"),
            item("300750", "宁德时代"),
            item("301660", "粤芯半导-U"),
            item("600001", "*ST美丽"),
            item("688981", "中芯国际"),
        ]
    }

    /// A book holding `items` of `day` at `rev`, the confirmed version published at 08:01 Shanghai
    /// on 2026-11-12, the server's newest day `latest` in `status`.
    pub(crate) fn book(day: u32, rev: u32, latest: (u32, DayStatus), items: Vec<InstrumentItem>) -> InstrumentBook {
        let mut set = InstrumentSet::from_items(Market::CnA, day, rev, items);
        (set.latest_day, set.latest_status) = (latest.0, Some(latest.1));
        (set.phase, set.published_us) = (Some(kunlun_client::InstrumentPhase::Confirmed), at(0, 8, 1) as i64);
        let mut b = InstrumentBook::default();
        assert_eq!(
            b.apply(
                Ok(InstrumentFetch {
                    head: head(day, rev, latest),
                    set: Some(set)
                }),
                latest.0
            ),
            next_for(latest.1)
        );
        b
    }

    /// `items` with the industries of four of them: two banks of two industries, a distillery, and
    /// a battery maker whose industry is in no group.
    pub(crate) fn classified(mut items: Vec<InstrumentItem>) -> Vec<InstrumentItem> {
        for item in &mut items {
            item.industry = match item.symbol.as_str() {
                "600519" => Some("食品饮料·白酒".into()),
                "000001" => Some("银行·国有大型银行".into()),
                "600000" => Some("银行·股份制银行".into()),
                "300750" => Some("电池".into()),
                _ => None,
            };
        }
        items
    }

    #[test]
    fn a_row_without_an_industry_keeps_the_one_held_before() {
        let latest = (DAY, DayStatus::Ready);
        let mut b = book(DAY, 1, latest, classified(items()));
        let of = |b: &InstrumentBook, code: &str| b.set().unwrap().get(code).unwrap().industry.clone();
        let mut next = items();
        next.iter_mut()
            .filter(|i| i.symbol == "600000")
            .for_each(|i| i.industry = Some("银行·城商行".into()));
        let mut set = InstrumentSet::from_items(Market::CnA, DAY, 2, next);
        (set.latest_day, set.latest_status) = (latest.0, Some(latest.1));
        b.apply(
            Ok(InstrumentFetch {
                head: head(DAY, 2, latest),
                set: Some(set),
            }),
            DAY,
        );
        assert_eq!(b.held(), Some((DAY, 2)));
        assert_eq!(of(&b, "600519").as_deref(), Some("食品饮料·白酒"), "kept");
        assert_eq!(of(&b, "600000").as_deref(), Some("银行·城商行"), "the row's own");
        assert_eq!(of(&b, "688981"), None, "never known");
    }

    fn next_for(status: DayStatus) -> Next {
        if status == DayStatus::Pending {
            Next::Retry
        } else {
            Next::Done
        }
    }

    /// The head of `day` at `rev` with the server's newest day `latest`.
    pub(crate) fn head(day: u32, rev: u32, latest: (u32, DayStatus)) -> InstrumentsPage {
        InstrumentsPage {
            request_id: 1,
            result: if day == 0 {
                InstrumentsResult::NotFound.as_u8()
            } else {
                0
            },
            reject_code: 0,
            market: 2,
            trading_day: day,
            rev,
            phase: 2,
            total: 8,
            latest_day: latest.0,
            latest_status: latest.1.as_u8(),
            published_us: 0,
            px_scale: 2,
            items: Vec::new(),
            next_cursor: String::new(),
            has_more: day != 0,
        }
    }

    fn codes(found: &[&InstrumentItem]) -> Vec<String> {
        found.iter().map(|r| r.symbol.clone()).collect()
    }

    #[test]
    fn a_login_before_0810_reads_at_once_and_again_at_0810() {
        let mut s = InstrumentSchedule::default();
        assert!(
            !s.due(at(0, 7, 0)) && s.next_wake(at(0, 7, 0)).is_none(),
            "nothing before the login"
        );
        s.on_logged_in(at(0, 7, 0));
        assert!(s.due(at(0, 7, 0)));
        s.on_started(at(0, 7, 0));
        assert!(!s.due(at(0, 7, 0)) && s.running() && s.next_wake(at(0, 7, 0)).is_none());
        // Yesterday's master only: not retried before 08:10, which reads it again.
        s.on_finished(Next::Retry, at(0, 7, 1));
        assert_eq!(s.next_wake(at(0, 7, 1)), Some(69 * MINUTE_US));
        assert!(!s.due(at(0, 8, 9)) && s.due(at(0, 8, 10)));
        s.on_started(at(0, 8, 10));
        s.on_finished(Next::Done, at(0, 8, 10));
        // Ready: the next reading is tomorrow's 08:10.
        assert_eq!(s.next_wake(at(0, 8, 10)), Some(DAY_US));
        assert!(!s.due(at(1, 8, 9)) && s.due(at(1, 8, 10)));
    }

    #[test]
    fn a_login_after_0810_waits_for_the_next_day() {
        let mut s = InstrumentSchedule::default();
        s.on_logged_in(at(0, 9, 30));
        s.on_started(at(0, 9, 30));
        s.on_finished(Next::Done, at(0, 9, 30));
        assert!(!s.due(at(0, 23, 59)) && !s.due(at(1, 8, 9)));
        assert!(s.due(at(1, 8, 10)), "the App left open reads at the next 08:10");
        assert_eq!(next_refresh(at(0, 8, 10)), Some(at(1, 8, 10)), "08:10 itself is past");
        assert_eq!(next_refresh(at(0, 8, 9)), Some(at(0, 8, 10)));
    }

    #[test]
    fn a_master_not_ready_is_asked_for_every_2_minutes_until_15_00() {
        let mut s = InstrumentSchedule::default();
        s.on_logged_in(at(0, 8, 20));
        s.on_started(at(0, 8, 20));
        s.on_finished(Next::Retry, at(0, 8, 20));
        assert_eq!(s.next_wake(at(0, 8, 20)), Some(RETRY_US));
        assert!(!s.due(at(0, 8, 21)) && s.due(at(0, 8, 22)));
        // Close to 15:00 the last retry still fits, the next one does not.
        assert_eq!(retry_at(at(0, 14, 58)), Some(at(0, 15, 0)));
        assert_eq!(retry_at(at(0, 14, 59)), None);
        assert_eq!(retry_at(at(0, 8, 9)), None, "08:10 reads it");
        assert_eq!(retry_at(at(0, 23, 0)), None);
        s.on_started(at(0, 14, 59));
        s.on_finished(Next::Retry, at(0, 14, 59));
        assert_eq!(
            s.next_wake(at(0, 14, 59)),
            Some(at(1, 8, 10) - at(0, 14, 59)),
            "after 15:00 only the next 08:10"
        );
    }

    #[test]
    fn failed_non_trading_and_ready_days_are_not_asked_for_again() {
        let mut s = InstrumentSchedule::default();
        s.on_logged_in(at(0, 10, 0));
        s.on_started(at(0, 10, 0));
        s.on_finished(Next::Done, at(0, 10, 0));
        assert!(!s.due(at(0, 14, 59)) && !s.due(at(1, 8, 9)) && s.due(at(1, 8, 10)));
        // What the book asks for: failed and non-trading are done, not started and pending retried.
        let latest = |status| book(20_261_111, 1, (DAY, status), vec![item("600519", "贵州茅台")]);
        let mut b = latest(DayStatus::Failed);
        assert_eq!(
            b.apply(
                Ok(InstrumentFetch {
                    head: head(20_261_111, 1, (DAY, DayStatus::Failed)),
                    set: None
                }),
                DAY
            ),
            Next::Done
        );
        assert_eq!(b.today_status(DAY), Some(TodayStatus::Failed));
        let mut b = latest(DayStatus::NonTrading);
        assert_eq!(
            b.apply(
                Ok(InstrumentFetch {
                    head: head(20_261_111, 1, (DAY, DayStatus::NonTrading)),
                    set: None
                }),
                DAY
            ),
            Next::Done
        );
        assert!(b.prices_current(DAY), "no trading today: the newest ready day is valid");
        let mut b = latest(DayStatus::Pending);
        assert_eq!(
            b.apply(
                Ok(InstrumentFetch {
                    head: head(20_261_111, 1, (DAY, DayStatus::Pending)),
                    set: None
                }),
                DAY
            ),
            Next::Retry
        );
        assert_eq!(
            b.apply(
                Ok(InstrumentFetch {
                    head: head(20_261_111, 1, (20_261_111, DayStatus::Ready)),
                    set: None
                }),
                DAY
            ),
            Next::Retry,
            "the server has not started today"
        );
        assert!(!b.prices_current(DAY));
    }

    #[test]
    fn a_notice_reads_at_once_or_after_the_running_reading() {
        let mut s = InstrumentSchedule::default();
        s.on_logged_in(at(0, 9, 0));
        s.on_started(at(0, 9, 0));
        s.on_finished(Next::Done, at(0, 9, 0));
        s.on_notice(at(0, 9, 20));
        assert!(s.due(at(0, 9, 20)));
        s.on_started(at(0, 9, 20));
        // A second notice while reading: once more right after it.
        s.on_notice(at(0, 9, 21));
        assert!(!s.due(at(0, 9, 21)));
        s.on_finished(Next::Done, at(0, 9, 22));
        assert!(s.due(at(0, 9, 22)));
        s.on_started(at(0, 9, 22));
        s.on_finished(Next::Done, at(0, 9, 22));
        assert!(!s.due(at(0, 9, 30)));
        // A click reads like a notice.
        s.reload(at(0, 9, 31));
        assert!(s.due(at(0, 9, 31)));
    }

    #[test]
    fn a_server_without_the_master_is_not_asked_again_until_the_next_login() {
        let mut s = InstrumentSchedule::default();
        s.on_logged_in(at(0, 7, 0));
        s.on_started(at(0, 7, 0));
        s.on_notice(at(0, 7, 0));
        s.on_finished(Next::Stop, at(0, 7, 0));
        assert!(!s.due(at(0, 7, 0)) && !s.due(at(0, 8, 10)) && !s.due(at(1, 8, 10)));
        assert_eq!(s.next_wake(at(0, 7, 0)), None);
        s.on_notice(at(0, 9, 0));
        assert!(!s.due(at(0, 9, 0)), "notices are ignored");
        // A reconnect or a click asks again.
        s.on_logged_in(at(0, 9, 0));
        assert!(s.due(at(0, 9, 0)));
        s.on_finished(Next::Stop, at(0, 9, 0));
        s.reload(at(0, 9, 1));
        assert!(s.due(at(0, 9, 1)));

        // The book: 4004 forgets what it held and names the reason.
        let mut b = book(DAY, 1, (DAY, DayStatus::Ready), items());
        let rejected = InstrumentsPage {
            result: InstrumentsResult::Unavailable.as_u8(),
            reject_code: RejectCode::UnsupportedMessage.as_u16(),
            ..head(0, 0, (0, DayStatus::Pending))
        };
        assert_eq!(
            b.apply(
                Ok(InstrumentFetch {
                    head: rejected,
                    set: None
                }),
                DAY
            ),
            Next::Stop
        );
        assert!(b.not_served() && b.set().is_none());
        assert_eq!(
            (b.label("600519"), b.search("600"), b.lookup("600519")),
            ("600519".to_string(), Vec::new(), Lookup::NoMaster)
        );
    }

    #[test]
    fn a_new_day_reads_nothing_until_0810_and_marks_the_master_as_yesterday_s() {
        let mut s = InstrumentSchedule::default();
        s.on_logged_in(at(0, 16, 0));
        s.on_started(at(0, 16, 0));
        s.on_finished(Next::Done, at(0, 16, 0));
        assert!(!s.due(at(1, 0, 0)) && !s.due(at(1, 0, 6)) && !s.due(at(1, 8, 9)));
        assert!(s.due(at(1, 8, 10)));
        let b = book(DAY, 2, (DAY, DayStatus::Ready), items());
        assert!(b.prices_current(DAY));
        assert!(
            !b.prices_current(DAY + 1),
            "after midnight the master held is the previous day's"
        );
        assert_eq!(b.today_status(DAY + 1), Some(TodayStatus::NotStarted));
        assert_eq!(b.label("600519"), "贵州茅台 (600519)", "names stay");
    }

    #[test]
    fn a_reading_replaces_the_master_only_when_complete() {
        let mut b = book(20_261_111, 1, (20_261_111, DayStatus::Ready), items());
        assert_eq!(b.held(), Some((20_261_111, 1)));
        // The same version: nothing read, nothing changes.
        assert_eq!(
            b.apply(
                Ok(InstrumentFetch {
                    head: head(20_261_111, 1, (DAY, DayStatus::Pending)),
                    set: None
                }),
                DAY
            ),
            Next::Retry
        );
        assert_eq!(
            (b.held(), b.today_status(DAY)),
            (Some((20_261_111, 1)), Some(TodayStatus::Pending))
        );
        // A partial reading keeps the master held.
        let mut partial = InstrumentSet::from_items(Market::CnA, DAY, 1, vec![item("600519", "贵州茅台")]);
        partial.end = kunlun_client::InstrumentsEnd::Failed;
        partial.result = InstrumentsResult::Unavailable.as_u8();
        assert_eq!(
            b.apply(
                Ok(InstrumentFetch {
                    head: head(DAY, 1, (DAY, DayStatus::Ready)),
                    set: Some(partial)
                }),
                DAY
            ),
            Next::Retry
        );
        assert!(matches!(
            b.failure(),
            Some(Failure::Answer {
                result: 1,
                reject_code: 0
            })
        ));
        assert_eq!(b.held(), Some((20_261_111, 1)));
        // A failed request too.
        assert_eq!(
            b.apply(Err(ClientError::Timeout("instruments response")), DAY),
            Next::Retry
        );
        assert!(matches!(b.failure(), Some(Failure::Error(_))) && b.set().is_some());
        // An unavailable head.
        let down = InstrumentsPage {
            result: InstrumentsResult::Unavailable.as_u8(),
            ..head(0, 0, (0, DayStatus::Pending))
        };
        assert_eq!(b.apply(Ok(InstrumentFetch { head: down, set: None }), DAY), Next::Retry);
        // Today's complete master replaces it.
        let mut today = InstrumentSet::from_items(
            Market::CnA,
            DAY,
            2,
            vec![item("600519", "贵州茅台"), item("688981", "中芯国际")],
        );
        (today.latest_day, today.latest_status) = (DAY, Some(DayStatus::Ready));
        assert_eq!(
            b.apply(
                Ok(InstrumentFetch {
                    head: head(DAY, 2, (DAY, DayStatus::Ready)),
                    set: Some(today)
                }),
                DAY
            ),
            Next::Done
        );
        assert_eq!(
            (b.held(), b.failure().is_none(), b.prices_current(DAY)),
            (Some((DAY, 2)), true, true)
        );
        assert_eq!(b.label("600000"), "600000", "a code the new master does not list");
        // No ready day yet at all: nothing held, asked for again.
        let mut fresh = InstrumentBook::default();
        assert_eq!(
            fresh.apply(
                Ok(InstrumentFetch {
                    head: head(0, 0, (DAY, DayStatus::Pending)),
                    set: None
                }),
                DAY
            ),
            Next::Retry
        );
        assert!(
            fresh.set().is_none()
                && fresh.failure().is_none()
                && fresh.latest() == Some((DAY, Some(DayStatus::Pending)))
        );
    }

    #[test]
    fn digits_search_codes_and_text_searches_names() {
        let b = book(DAY, 1, (DAY, DayStatus::Ready), items());
        assert_eq!(codes(&b.search("600")), ["600000", "600001", "600519"]);
        assert_eq!(codes(&b.search(" 6005 ")), ["600519"]);
        assert_eq!(codes(&b.search("9")), Vec::<String>::new());
        // Names: inside the name, the ones starting with the text first; spaces, full width and
        // case do not matter.
        assert_eq!(codes(&b.search("银行")), ["000001", "600000"]);
        assert_eq!(codes(&b.search("茅台")), ["600519"]);
        assert_eq!(
            codes(&b.search("万科")),
            ["000002"],
            "the double space of the name is ignored"
        );
        assert_eq!(
            codes(&b.search("万科a")),
            ["000002"],
            "a full-width letter matches its ASCII one"
        );
        assert_eq!(codes(&b.search("st美")), ["600001"]);
        assert_eq!(codes(&b.search("半导-u")), ["301660"]);
        let mut more = items();
        more.push(item("601398", "工商银行"));
        more.push(item("601988", "中国银行"));
        more.push(item("601288", "银行指数"));
        let b2 = book(DAY, 1, (DAY, DayStatus::Ready), more);
        assert_eq!(
            codes(&b2.search("银行")),
            ["601288", "000001", "600000", "601398", "601988"],
            "a name starting with it first"
        );
        // ASCII letters (an FX pair) and empty text suggest nothing; neither does a missing master.
        assert!(b.search("EUR").is_empty() && b.search("").is_empty() && b.search("  ").is_empty());
        assert!(InstrumentBook::default().search("600").is_empty());
        assert!(b.search("拼音").is_empty());
        // What the caller prefers comes first, among what matches only.
        let mine = |code: &str| ["600519", "000001", "300750"].contains(&code);
        assert_eq!(codes(&b.search_preferring("60", &mine)), ["600519", "600000", "600001"]);
        assert_eq!(codes(&b.search_preferring("浦发", &mine)), ["600000"]);
        assert_eq!(codes(&b.search_preferring("银行", &mine)), ["000001", "600000"]);
    }

    #[test]
    fn suggestions_stop_at_twenty() {
        let many: Vec<InstrumentItem> = (0..30)
            .map(|i| item(&format!("6000{i:02}"), &format!("测试{i:02}银行")))
            .collect();
        let b = book(DAY, 1, (DAY, DayStatus::Ready), many);
        let found = b.search("6000");
        assert_eq!(found.len(), MAX_SUGGESTIONS);
        assert_eq!(
            (found[0].symbol.as_str(), found[19].symbol.as_str()),
            ("600000", "600019")
        );
        assert_eq!(b.search("银行").len(), MAX_SUGGESTIONS);
        assert_eq!(b.search("测试").len(), MAX_SUGGESTIONS);
    }

    #[test]
    fn price_hints_warn_outside_the_limits_and_hide_on_another_day() {
        let px = |m: i64| Price::new(m, 2);
        let b = book(DAY, 2, (DAY, DayStatus::Ready), items());
        let h = price_hints(&b, "600519", px(180_000), DAY).unwrap();
        assert_eq!(
            h,
            PriceHints {
                prev_close: px(170_000),
                limits: Some((px(187_000).unwrap(), px(153_000).unwrap())),
                computed: false,
                outside: false
            }
        );
        assert!(price_hints(&b, "600519", px(187_001), DAY).unwrap().outside);
        assert!(
            price_hints(&b, "600519", Price::new(15_299, 1), DAY).unwrap().outside,
            "1529.9 is below 1530.00"
        );
        assert!(
            !price_hints(&b, "600519", px(153_000), DAY).unwrap().outside,
            "the limits themselves are allowed"
        );
        assert!(!price_hints(&b, "600519", None, DAY).unwrap().outside);
        assert_eq!(price_hints(&b, "300751", px(1), DAY), None, "not listed");
        // Yesterday's master on a trading day: nothing.
        assert_eq!(price_hints(&b, "600519", px(180_000), DAY + 1), None);
        // No limit, computed limits.
        let mut free = item("688827", "C钶锐");
        (free.flags, free.limit_up_m, free.limit_down_m) = (Flags::NEW_LISTING.with(Flags::NO_LIMIT), None, None);
        let mut computed = item("000001", "平安银行");
        computed.limit_source = LimitSource::Computed.as_u8();
        let b = book(DAY, 1, (DAY, DayStatus::Ready), vec![free, computed]);
        assert_eq!(
            price_hints(&b, "688827", px(1), DAY).map(|h| (h.limits, h.outside)),
            Some((None, false))
        );
        assert!(price_hints(&b, "000001", px(180_000), DAY).unwrap().computed);
        assert_eq!(
            (month_day(DAY), month_day(20_260_105)),
            ("11/12".into(), "01/05".into())
        );
    }

    #[test]
    fn search_keys_drop_spaces_and_fold_full_width() {
        assert_eq!(search_key("万  科Ａ"), "万科A");
        assert_eq!(search_key("*st 美丽"), "*ST美丽");
        assert_eq!(
            search_key("　ＳＴ１"),
            "ST1",
            "an ideographic space and full-width digits"
        );
    }

    #[test]
    fn the_master_kept_on_this_computer_names_and_finds_but_gives_no_prices() {
        // Kept with its prices, to show they are not used.
        let mut b = InstrumentBook::from_saved(InstrumentSet::from_items(Market::CnA, DAY, 3, items()), 42);
        assert_eq!(
            (b.saved_us(), b.held(), b.set().map(InstrumentSet::len)),
            (Some(42), None, Some(8)),
            "held is none: the first reading reads it whole"
        );
        assert_eq!(b.label("600519"), "贵州茅台 (600519)");
        assert_eq!(codes(&b.search("银行")), ["000001", "600000"]);
        assert!(matches!(b.lookup("600519"), Lookup::Found(i) if i.name == "贵州茅台"));
        assert_eq!(b.lookup("600002"), Lookup::NoMaster, "it may have been listed since");
        assert!(!b.prices_current(DAY), "not even when it is of today");
        assert_eq!(
            (
                price_hints(&b, "600519", Price::new(190_000, 2), DAY),
                base_price(&b, "600519")
            ),
            (None, None)
        );

        // A failed reading or one that brings no master keeps it.
        assert_eq!(
            b.apply(Err(ClientError::Timeout("instruments response")), DAY),
            Next::Retry
        );
        assert_eq!(
            b.apply(
                Ok(InstrumentFetch {
                    head: head(0, 0, (DAY, DayStatus::Pending)),
                    set: None
                }),
                DAY
            ),
            Next::Retry
        );
        assert_eq!(
            (b.saved_us(), b.label("600519").as_str()),
            (Some(42), "贵州茅台 (600519)")
        );
        b.end_session();
        assert_eq!(b.saved_us(), Some(42), "a logout keeps it like any master");

        // The server's master takes its place.
        let mut renamed = items();
        renamed
            .iter_mut()
            .filter(|i| i.symbol == "600519")
            .for_each(|i| i.name = "XD贵州茅".into());
        let mut today = InstrumentSet::from_items(Market::CnA, DAY, 4, renamed);
        (today.latest_day, today.latest_status) = (DAY, Some(DayStatus::Ready));
        assert_eq!(
            b.apply(
                Ok(InstrumentFetch {
                    head: head(DAY, 4, (DAY, DayStatus::Ready)),
                    set: Some(today)
                }),
                DAY
            ),
            Next::Done
        );
        assert_eq!((b.saved_us(), b.held()), (None, Some((DAY, 4))));
        assert!(
            b.prices_current(DAY)
                && price_hints(&b, "600519", None, DAY).is_some()
                && base_price(&b, "600519").is_some()
        );
        assert_eq!(
            (b.label("600519"), codes(&b.search("XD贵州"))),
            ("XD贵州茅 (600519)".to_string(), vec!["600519".to_string()])
        );
        assert_eq!(b.lookup("600002"), Lookup::NotListed);

        // `4004` forgets it with everything else.
        let mut b = InstrumentBook::from_saved(InstrumentSet::from_items(Market::CnA, DAY, 3, items()), 42);
        let rejected = InstrumentsPage {
            result: InstrumentsResult::Unavailable.as_u8(),
            reject_code: RejectCode::UnsupportedMessage.as_u16(),
            ..head(0, 0, (0, DayStatus::Pending))
        };
        assert_eq!(
            b.apply(
                Ok(InstrumentFetch {
                    head: rejected,
                    set: None
                }),
                DAY
            ),
            Next::Stop
        );
        assert_eq!(
            (b.saved_us(), b.set().is_none(), b.label("600519")),
            (None, true, "600519".to_string())
        );
    }
}
