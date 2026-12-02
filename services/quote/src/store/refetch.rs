//! `kunlun-quote bars-refetch`: the bars of past trading days fetched again from one source
//! (`--source`, else the primary source of `[markets.cna.source]` when it is an HTTP source), and
//! the stored bars other sources gave rewritten with them. It works on a stopped service, through the same adapter and normalization as the
//! service ([`build_source`], [`normalize`]) and the same store statements ([`sql::upsert_bar`]),
//! on SQLite and MySQL.
//!
//! ```text
//! kunlun-quote bars-refetch [--source tencent|eastmoney|sina|sse] [--from YYYYMMDD] [--to YYYYMMDD]
//!                           [--bars <n>] [--symbol <code>[,<code>...]]
//!                           [--replace <source>[,<source>...]|all] [--dry-run | --yes] [--config <path>]
//! ```
//!
//! **The exchange source** (`--source sse`, the SSE's own bars): it serves Shanghai-listed
//! symbols only; every other symbol is listed `skipped (not served)`, causes no request and is no
//! failure. Its bars are an authority: a refetch from a vendor source (`tencent`, `eastmoney`,
//! `sina`) keeps them (`kept`) unless `--replace` names `sse`; `all` means every source other than
//! `--source` except an exchange source. Without `--replace`, a refetch from `sse` rewrites the
//! bars of every other source (`tencent,eastmoney,sina,file,scripted`), a refetch from a vendor
//! source those of `sina`.
//!
//! **Before any request** it refuses while the admin address is in use (exit code 4: a running
//! service keeps the bars of the previous and the current trading day in memory and writes them
//! again), while a MySQL primary is unreachable, and while the MySQL buffer holds bars or cannot
//! be read (exit code 6: buffered bars are revisions MySQL does not hold yet; starting the service
//! once replays them). Without `--dry-run` or `--yes` it lists the symbols it would ask for, with
//! their stored bars by source, sends nothing and exits with code 2.
//!
//! **Symbols**: `--symbol` (repeatable, or a comma list), else every symbol with stored bars in
//! the range. Without `--from` the symbols come from the stored bars of the days the source's
//! window covers by the trading calendar (`[markets.cna] holidays_file`); a symbol without stored
//! bars in the range the answers give is then skipped (nothing written). A symbol named by
//! `--symbol` is taken whatever the store holds.
//!
//! **Requests**: one per symbol for the newest bars of the depth ([`depth`]): `--bars`, else with
//! `--from` the bars of the trading days from `from` on by the calendar plus one day, else
//! [`DEFAULT_DEPTH`] (800, about 16.7 trading days); never more than the source serves (Tencent
//! 800, Eastmoney 1536, Sina 5025, SSE 11999). Each has `[markets.cna.source] history_timeout_ms`,
//! their starts at least `[markets.cna.schedule] min_interval_ms` apart plus a random share of up
//! to `jitter_pct` percent of it ([`request_gap_ms`]). A symbol whose request fails (an anomaly, a
//! timeout, an unknown symbol) is reported, and the others go on. Every bar goes through
//! [`normalize`]; only complete bars count (`final_settle_s` after their end by the source's
//! clock).
//!
//! **Range** (`[from, to]`, trading days, both inclusive), from the answers unless given:
//!
//! - `to`: the newest trading day whose last bar is complete by the source's clock, over every
//!   answer ([`newest_closed_day`]); after the close of a trading day, that day.
//! - `from`: the oldest trading day an answer holds whole, every bar of the day complete
//!   ([`oldest_whole_day`]), over the answers that reached the source's limit ([`default_from`]):
//!   never a day the window starts inside. When no answer reached the limit, the source sent all
//!   it has, and `from` is the oldest whole day of any answer.
//!
//! **Per bar of the range** ([`plan_symbol`]; `--replace` names the sources whose stored bars are
//! rewritten, by default as above, `all` for every source but an exchange source; the refetch
//! source itself never counts as replaceable):
//!
//! | Stored bar | Source's complete bar | Count | Write |
//! |---|---|---|---|
//! | none | present | `inserted` | the source's bar, revision 1 |
//! | of a source to replace | other values, or the stored bar not complete | `changed` | the source's bar with `rev + 1`, the source's name, `updated_us` now, complete |
//! | of a source to replace | the same values | `relabeled` | as `changed`: only the source's name and the revision move |
//! | of the refetch source | other values, or the stored bar not complete | `changed` | as above |
//! | of the refetch source | the same values | `kept` | none |
//! | of another source | present | `kept` | none |
//! | any | absent (not sent, not complete, or rejected) | `unavailable` | none |
//!
//! "Values" are the four prices at the instrument's scale and the volume. A rewritten bar takes
//! the next revision, so the service and its subscribers take it as newer; `first_seen_us` stays.
//!
//! **Writes**: one transaction per symbol, which reads the stored bars and writes the plan with
//! the store's conditional upsert. `--dry-run` writes nothing and lists the [`TOP_DIFFS`] largest
//! price differences (basis points of the stored price) of the bars that would change. The fetch
//! log is not written.
//!
//! **Output**: one progress line per request (and per symbol the source does not serve) through
//! the caller's callback (stderr in the binary); then a header with the source, the replace set,
//! the depth (`bars=`), the store, the range and where each bound came from, one line per symbol
//! (`changed relabeled inserted kept unavailable failed`), a totals line and notes.
//!
//! | Exit code | When |
//! |---|---|
//! | 0 | Every symbol served answered (a dry run, or written), or the source serves none of them |
//! | 2 | Neither `--dry-run` nor `--yes` (the symbols listed, nothing sent); a bad argument |
//! | 4 | The admin address is in use: the service runs |
//! | 5 | A symbol's request failed (the other symbols are done), or the answers give no range |
//! | 6 | The primary store is unreachable, the buffer holds bars, or a read or write failed |

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use chrono::{DateTime, NaiveTime, TimeZone};
use chrono_tz::Tz;
use kunlun_common::quote::cna::CnaBar;
use kunlun_db::pool::DbPool;
use kunlun_db::DbTarget;
use rand::Rng;

use super::cli::{admin_in_use, close, open_stores, Outcome, Stores};
use super::rows::{day_number, day_of_number, BarRow};
use super::sql;
use crate::app::{build_source, QuoteError};
use crate::config::{QuoteConfig, SourceKind, QUOTE_DB};
use crate::core::clock::Clock;
use crate::markets::cna::calendar::CnaCalendar;
use crate::markets::cna::schedule::{bar_ends, bars_between, fetch_windows, history_window_start};
use crate::markets::cna::source::sina::snippet;
use crate::markets::cna::source::{clock_now, is_final, normalize, BarFetch, BarRules, FetchOutcome, Normalized};
use crate::markets::cna::state::same_content;
use crate::markets::cna::{stored_bar, CnaInstruments};

/// Price differences `--dry-run` lists.
pub const TOP_DIFFS: usize = 10;
/// Source whose stored bars a refetch from a vendor source rewrites unless `--replace` names
/// others.
pub const DEFAULT_REPLACE: &str = "sina";
/// Bars asked for without `--bars` and `--from` (Tencent's whole window, about 16.7 trading days),
/// at most what the source serves.
pub const DEFAULT_DEPTH: u32 = 800;

/// Sources whose stored bars a refetch rewrites (`--replace`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Replace {
    /// Every source other than the refetch source, except an exchange source (`all`).
    All,
    /// The named sources (`sina`, `sina,eastmoney`, `sse`).
    Sources(Vec<String>),
}

impl Default for Replace {
    fn default() -> Self {
        Replace::Sources(vec![DEFAULT_REPLACE.to_string()])
    }
}

impl Replace {
    /// `all`, or a comma list of source names (`tencent`, `eastmoney`, `sina`, `file`,
    /// `scripted`, `sse`).
    pub fn parse(s: &str) -> Result<Self, String> {
        let t = s.trim();
        if t == "all" {
            return Ok(Replace::All);
        }
        let mut names: Vec<String> = Vec::new();
        for part in t.split(',').map(str::trim) {
            if SourceKind::from_name(part).is_none() {
                return Err(format!("--replace {s:?}: {part:?} is not a source name (all, or a comma list of tencent, eastmoney, sina, file, scripted, sse)"));
            }
            if !names.iter().any(|n| n == part) {
                names.push(part.to_string());
            }
        }
        Ok(Replace::Sources(names))
    }

    /// The sources rewritten without `--replace` by a refetch from `source`: from an exchange
    /// source every other kind, from a vendor source [`DEFAULT_REPLACE`].
    pub fn default_for(source: SourceKind) -> Self {
        if !source.is_authority() {
            return Replace::default();
        }
        Replace::Sources(
            SourceKind::ALL
                .iter()
                .filter(|k| !k.is_authority())
                .map(|k| k.as_str().to_string())
                .collect(),
        )
    }

    /// Whether a stored bar that `stored` gave is rewritten by a refetch from `refetch`; never a
    /// bar of the refetch source itself, which changes only when its values differ, and a bar of
    /// an exchange source only when named.
    pub fn covers(&self, stored: &str, refetch: &str) -> bool {
        stored != refetch
            && (match self {
                Replace::All => !SourceKind::is_authority_name(stored),
                Replace::Sources(names) => names.iter().any(|n| n == stored),
            })
    }

    /// `all`, or the names separated by commas.
    pub fn label(&self) -> String {
        match self {
            Replace::All => "all".to_string(),
            Replace::Sources(names) => names.join(","),
        }
    }
}

/// Arguments of `bars-refetch`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefetchArgs {
    /// Source asked (`--source`); when absent, the primary source of the configuration
    /// ([`RefetchArgs::source_in`]).
    pub source: Option<SourceKind>,
    /// First trading day (`--from`, `YYYYMMDD`); from the answers when absent.
    pub from: Option<u32>,
    /// Last trading day (`--to`, `YYYYMMDD`); from the answers when absent.
    pub to: Option<u32>,
    /// Bars one request asks for (`--bars`); [`depth`] when absent.
    pub bars: Option<u32>,
    /// Symbols (`--symbol`); every symbol with stored bars in the range when empty.
    pub symbols: Vec<String>,
    /// Sources whose stored bars are rewritten (`--replace`); [`Replace::default_for`] the
    /// source when absent.
    pub replace: Option<Replace>,
    /// Compare and report, write nothing (`--dry-run`).
    pub dry_run: bool,
    /// Write (`--yes`).
    pub yes: bool,
}

impl RefetchArgs {
    /// The source asked: `--source`, else the primary source of `cfg` (`[markets.cna.source]
    /// kind`) when it is an HTTP source. A primary source that is not one (the `file` source of the
    /// templates) asks for `--source`; whether a vendor source is compiled in is
    /// [`build_source`]'s check.
    pub fn source_in(&self, cfg: &QuoteConfig) -> Result<SourceKind, String> {
        if let Some(source) = self.source {
            return Ok(source);
        }
        let primary = cfg.markets.cna.source.kind;
        if primary.is_http() {
            return Ok(primary);
        }
        Err(
            format!(
                "bars-refetch needs --source tencent|eastmoney|sina|sse: the primary source ([markets.cna.source] kind = {:?}) is not an HTTP source",
                primary.as_str()
            )
        )
    }

    /// The sources whose stored bars are rewritten by a refetch from `source`: `--replace`, else
    /// the default of the source.
    pub fn replace_set(&self, source: SourceKind) -> Replace {
        self.replace.clone().unwrap_or_else(|| Replace::default_for(source))
    }

    /// Check the arguments together: an HTTP source when one is named, six-digit symbols,
    /// `from <= to`, at least one bar, and not both `--dry-run` and `--yes`.
    pub fn check(&self) -> Result<(), String> {
        if let Some(source) = self.source.filter(|s| !s.is_http()) {
            return Err(format!(
                "--source {:?} must be tencent, eastmoney, sina or sse",
                source.as_str()
            ));
        }
        if self.bars == Some(0) {
            return Err("--bars must be at least 1".into());
        }
        if let Some(s) = self
            .symbols
            .iter()
            .find(|s| s.len() != 6 || !s.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(format!("--symbol {s:?} is not an A-share symbol (six digits)"));
        }
        if let (Some(f), Some(t)) = (self.from, self.to) {
            if f > t {
                return Err(format!("--from {f} is after --to {t}"));
            }
        }
        if self.dry_run && self.yes {
            return Err("--dry-run and --yes exclude each other".into());
        }
        Ok(())
    }
}

/// A day of `--from` or `--to` (`YYYYMMDD`).
pub fn parse_day_arg(flag: &str, s: &str) -> Result<u32, String> {
    s.trim()
        .parse::<u32>()
        .ok()
        .filter(|v| day_of_number(*v).is_some())
        .ok_or_else(|| format!("{flag} {s:?} must be a day YYYYMMDD"))
}

/// The source of `--source`: `tencent`, `eastmoney`, `sina` or `sse`.
pub fn parse_source(s: &str) -> Result<SourceKind, String> {
    SourceKind::from_name(s.trim())
        .filter(|k| k.is_http())
        .ok_or_else(|| format!("--source {s:?} must be tencent, eastmoney, sina or sse"))
}

/// The number of `--bars`: 1 or more.
pub fn parse_bars(s: &str) -> Result<u32, String> {
    s.trim()
        .parse::<u32>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| format!("--bars {s:?} must be a number of bars (1 or more)"))
}

/// Bars one request asks for: `bars` (`--bars`) when given, else `from_bars` (the bars from
/// `--from` on, see [`bars_from`]) when given, else [`DEFAULT_DEPTH`]; within 1 ..= `max`, the
/// most the source serves.
pub fn depth(bars: Option<u32>, from_bars: Option<u32>, max: u32) -> u32 {
    bars.or(from_bars).unwrap_or(DEFAULT_DEPTH).clamp(1, max.max(1))
}

/// The bars of the trading days from `from` (`YYYYMMDD`) up to `now_us`, by the trading calendar
/// of the holiday file, plus one trading day's bars: a window that covers `from` with a day of
/// margin.
fn bars_from(cfg: &QuoteConfig, from: u32, now_us: i64, tz: &Tz) -> Result<Option<u32>, QuoteError> {
    let cna = &cfg.markets.cna;
    let calendar = holiday_calendar(cfg)?;
    let (Some(start), Some(now)) = (
        day_of_number(from),
        DateTime::from_timestamp_micros(now_us).map(|t| t.with_timezone(tz).naive_local()),
    ) else {
        return Ok(None);
    };
    let windows = fetch_windows(&cna.sessions);
    let day_bars = u32::try_from(bar_ends(&windows, cna.schedule.bar_period_s).len()).unwrap_or(u32::MAX);
    let n = bars_between(
        &windows,
        cna.schedule.bar_period_s,
        start.and_time(NaiveTime::MIN),
        now,
        |d| calendar.is_trading_day(d),
    );
    Ok(Some(n.saturating_add(day_bars)))
}

/// The trading calendar of `[markets.cna]`: its weekdays and the holiday file.
fn holiday_calendar(cfg: &QuoteConfig) -> Result<CnaCalendar, QuoteError> {
    let mut calendar = CnaCalendar::new(&cfg.markets.cna.trading_weekdays);
    if let Some(path) = cfg.holidays_path() {
        calendar
            .load_holidays(&path)
            .map_err(|e| QuoteError::Config(format!("[markets.cna] holidays_file: {e}")))?;
    }
    Ok(calendar)
}

/// The symbols of every `--symbol` value, each split at commas, in order without repeats.
pub fn parse_symbols(values: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in values
        .iter()
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !out.iter().any(|o| o == s) {
            out.push(s.to_string());
        }
    }
    out
}

/// Least time (milliseconds) between the starts of two requests: `min_interval_ms`, lengthened by
/// `permille` thousandths (0 ..= 1000) of `jitter_pct` percent of it.
pub fn request_gap_ms(min_interval_ms: u64, jitter_pct: u8, permille: u32) -> u64 {
    let span = min_interval_ms.saturating_mul(u64::from(jitter_pct.min(100))) / 100;
    min_interval_ms.saturating_add(span.saturating_mul(u64::from(permille.min(1_000))) / 1_000)
}

/// One symbol's answer as the range and the comparison need it.
#[derive(Debug, Clone, Default)]
pub struct Fetched {
    /// The complete bars, by end.
    pub bars: BTreeMap<i64, Normalized>,
    /// Bars the source sent (complete, forming and rejected).
    pub sent: usize,
    /// Bars normalization rejected.
    pub rejected: usize,
    /// Whether the answer reached the source's limit (as many bars as asked for), so that its
    /// window may start inside a day.
    pub cut: bool,
    /// The time completion was judged by: the source's clock, else the local one.
    pub judged_us: i64,
}

impl Fetched {
    /// An answer of `sent` raw bars judged at `judged_us`, keeping the complete ones of
    /// `normalized`; `cut` when `sent` reached `asked`.
    pub fn of(
        normalized: impl IntoIterator<Item = Normalized>,
        sent: usize,
        rejected: usize,
        asked: u32,
        judged_us: i64,
    ) -> Self {
        let bars = normalized
            .into_iter()
            .filter(|n| n.bar.is_final)
            .map(|n| (n.bar.bar_end_us, n))
            .collect();
        Self {
            bars,
            sent,
            rejected,
            cut: sent >= usize::try_from(asked).unwrap_or(usize::MAX),
            judged_us,
        }
    }

    /// Complete bars per trading day.
    fn days(&self) -> BTreeMap<u32, usize> {
        let mut out: BTreeMap<u32, usize> = BTreeMap::new();
        for n in self.bars.values() {
            *out.entry(n.trading_day).or_default() += 1;
        }
        out
    }
}

/// The oldest trading day of `f` it holds whole: `day_bars` complete bars (every bar of the day).
pub fn oldest_whole_day(f: &Fetched, day_bars: usize) -> Option<u32> {
    f.days().into_iter().find(|(_, n)| *n >= day_bars).map(|(d, _)| d)
}

/// The newest trading day of `f` that is over by the time it was judged by: its last bar
/// (`close_of(day)`) complete `final_settle_s` after its end.
pub fn newest_closed_day(f: &Fetched, close_of: impl Fn(u32) -> Option<i64>, final_settle_s: u32) -> Option<u32> {
    f.days()
        .into_keys()
        .rev()
        .find(|d| close_of(*d).is_some_and(|end| is_final(f.judged_us, end, final_settle_s)))
}

/// `from` of the answers without `--from` (see the module documentation): the latest oldest whole
/// day over the answers that reached the source's limit; when none did, the earliest one over
/// all answers.
pub fn default_from(answers: &[&Fetched], day_bars: usize) -> Option<u32> {
    if answers.iter().any(|f| f.cut) {
        answers
            .iter()
            .filter(|f| f.cut)
            .filter_map(|f| oldest_whole_day(f, day_bars))
            .max()
    } else {
        answers.iter().filter_map(|f| oldest_whole_day(f, day_bars)).min()
    }
}

/// What a refetch does to one symbol's bars of the range, by kind.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    /// Stored bars rewritten with other values.
    pub changed: u64,
    /// Stored bars rewritten with the same values: only the source's name changes.
    pub relabeled: u64,
    /// Source bars without a stored bar.
    pub inserted: u64,
    /// Stored bars left as they are.
    pub kept: u64,
    /// Stored bars the source did not return complete.
    pub unavailable: u64,
}

impl Counts {
    fn add(&mut self, o: &Counts) {
        self.changed += o.changed;
        self.relabeled += o.relabeled;
        self.inserted += o.inserted;
        self.kept += o.kept;
        self.unavailable += o.unavailable;
    }
}

/// The largest price change of a bar that changes.
#[derive(Debug, Clone, PartialEq)]
pub struct PriceDiff {
    /// Symbol.
    pub symbol: String,
    /// End of the bar (UTC unix microseconds).
    pub bar_end_us: i64,
    /// `open`, `high`, `low` or `close`.
    pub field: &'static str,
    /// The stored price.
    pub stored: String,
    /// The source's price.
    pub fetched: String,
    /// `(fetched - stored) / stored` in basis points.
    pub bp: f64,
    /// Source of the stored bar.
    pub stored_source: String,
}

/// The writes and counts of one symbol.
#[derive(Debug, Clone, Default)]
pub struct SymbolPlan {
    /// Counts by kind.
    pub counts: Counts,
    /// Rows to write, oldest first.
    pub writes: Vec<BarRow>,
    /// The largest price change of each bar that changes in price.
    pub diffs: Vec<PriceDiff>,
}

/// What [`plan_symbol`] compares with.
#[derive(Debug, Clone)]
pub struct Compare<'a> {
    /// Symbol.
    pub symbol: &'a str,
    /// Bar period (seconds).
    pub period_s: u32,
    /// Price scale of the instrument.
    pub scale: u8,
    /// Name of the refetch source.
    pub source: &'a str,
    /// Sources whose stored bars are rewritten.
    pub replace: &'a Replace,
    /// Time of the writes (UTC unix microseconds).
    pub now_us: i64,
}

/// `(fetched - stored) / stored` in basis points; `None` when a price does not parse or the stored
/// one is not positive.
fn basis_points(stored: &str, fetched: &str) -> Option<f64> {
    let s: f64 = stored.parse().ok()?;
    let f: f64 = fetched.parse().ok()?;
    (s > 0.0).then(|| ((f - s) / s) * 10_000.0)
}

/// The largest price change from `stored` to `fetched`: field, stored price, new price, basis
/// points.
fn largest_change(stored: &CnaBar, fetched: &CnaBar) -> Option<(&'static str, String, String, f64)> {
    [
        ("open", &stored.open, &fetched.open),
        ("high", &stored.high, &fetched.high),
        ("low", &stored.low, &fetched.low),
        ("close", &stored.close, &fetched.close),
    ]
    .into_iter()
    .filter(|(_, s, f)| s != f)
    .filter_map(|(name, s, f)| basis_points(s, f).map(|bp| (name, s.clone(), f.clone(), bp)))
    .max_by(|a, b| a.3.abs().total_cmp(&b.3.abs()))
}

/// Compare the stored bars of the range (`stored`) with the source's complete bars of the range
/// (`fetched`), by the table of the module documentation.
pub fn plan_symbol(c: &Compare<'_>, stored: &[BarRow], fetched: &BTreeMap<i64, Normalized>) -> SymbolPlan {
    let by_end: BTreeMap<i64, &BarRow> = stored.iter().map(|r| (r.bar.bar_end_us, r)).collect();
    let mut plan = SymbolPlan::default();
    let row = |n: &Normalized, rev: u32, first_seen_us: i64| BarRow {
        symbol: c.symbol.to_string(),
        period_s: c.period_s,
        trading_day: n.trading_day,
        bar: CnaBar {
            is_final: true,
            rev,
            ..n.bar.clone()
        },
        source: c.source.to_string(),
        first_seen_us,
        updated_us: c.now_us,
    };
    for (end, n) in fetched {
        let Some(old) = by_end.get(end) else {
            plan.counts.inserted += 1;
            plan.writes.push(row(n, 1, c.now_us));
            continue;
        };
        let own = old.source == c.source;
        if !own && !c.replace.covers(&old.source, c.source) {
            plan.counts.kept += 1;
            continue;
        }
        let was = stored_bar(old.bar.clone(), c.scale);
        let same = old.bar.is_final && same_content(&was, &n.bar);
        if same && own {
            plan.counts.kept += 1;
            continue;
        }
        if same {
            plan.counts.relabeled += 1;
        } else {
            plan.counts.changed += 1;
            if let Some((field, s, f, bp)) = largest_change(&was, &n.bar) {
                plan.diffs.push(PriceDiff {
                    symbol: c.symbol.to_string(),
                    bar_end_us: *end,
                    field,
                    stored: s,
                    fetched: f,
                    bp,
                    stored_source: old.source.clone(),
                });
            }
        }
        plan.writes
            .push(row(n, old.bar.rev.saturating_add(1), old.first_seen_us));
    }
    plan.counts.unavailable = stored
        .iter()
        .filter(|r| !fetched.contains_key(&r.bar.bar_end_us))
        .count() as u64;
    plan
}

/// Local `YYYY-MM-DD HH:MM` of `us` in `tz`.
fn local_minute(us: i64, tz: &Tz) -> String {
    DateTime::from_timestamp_micros(us).map_or_else(
        || "-".into(),
        |t| t.with_timezone(tz).format("%Y-%m-%d %H:%M").to_string(),
    )
}

/// Local `YYYY-MM-DD HH:MM:SS` of `us` in `tz`.
fn local_second(us: i64, tz: &Tz) -> String {
    DateTime::from_timestamp_micros(us).map_or_else(
        || "-".into(),
        |t| t.with_timezone(tz).format("%Y-%m-%d %H:%M:%S").to_string(),
    )
}

/// End of the last bar of `day` (`YYYYMMDD`) at local `close` in `tz`.
fn day_close_us(day: u32, close: NaiveTime, tz: &Tz) -> Option<i64> {
    let d = day_of_number(day)?;
    tz.from_local_datetime(&d.and_time(close))
        .single()
        .map(|t| t.timestamp_micros())
}

/// The trading day the window of the newest `n` bars ended by `now_us` starts on, by the trading
/// calendar of the holiday file: where the symbols are chosen from without `--from`.
fn calendar_window_start(cfg: &QuoteConfig, n: u32, now_us: i64, tz: &Tz) -> Result<Option<u32>, QuoteError> {
    let cna = &cfg.markets.cna;
    let calendar = holiday_calendar(cfg)?;
    let Some(now) = DateTime::from_timestamp_micros(now_us).map(|t| t.with_timezone(tz).naive_local()) else {
        return Ok(None);
    };
    let start = history_window_start(&fetch_windows(&cna.sessions), cna.schedule.bar_period_s, now, n, |d| {
        calendar.is_trading_day(d)
    });
    Ok(start.map(|t| day_number(t.date())))
}

/// Header of the table of symbols.
fn table_head() -> String {
    format!(
        "{:<8} {:>8} {:>9} {:>8} {:>7} {:>11} {:>6}  {}",
        "symbol", "changed", "relabeled", "inserted", "kept", "unavailable", "failed", "note"
    )
}

/// One line of the table: the counts (`-` for a symbol that failed), the failures and a note.
fn table_row(symbol: &str, counts: Option<&Counts>, failed: u64, note: &str) -> String {
    let line = match counts {
        Some(c) => format!(
            "{symbol:<8} {:>8} {:>9} {:>8} {:>7} {:>11} {failed:>6}  {note}",
            c.changed, c.relabeled, c.inserted, c.kept, c.unavailable
        ),
        None => format!(
            "{symbol:<8} {:>8} {:>9} {:>8} {:>7} {:>11} {failed:>6}  {note}",
            "-", "-", "-", "-", "-"
        ),
    };
    line.trim_end().to_string()
}

/// Where the store is, for the header (`sqlite://...`, MySQL without the password).
fn store_label(cfg: &QuoteConfig) -> String {
    DbTarget::from_config(&cfg.database.connection())
        .map_or_else(|_| "-".to_string(), |t| t.with_names(&QUOTE_DB).redacted().to_string())
}

/// `bars-refetch` (see the module documentation). `clock` gives the time of the writes and of
/// the calendar's estimate; `progress` gets one line per request as it ends.
pub async fn bars_refetch(
    cfg: &QuoteConfig,
    args: &RefetchArgs,
    clock: &Clock,
    progress: &(dyn Fn(&str) + Sync),
) -> Result<Outcome, QuoteError> {
    args.check().map_err(QuoteError::Config)?;
    let source = args.source_in(cfg).map_err(QuoteError::Config)?;
    if admin_in_use(cfg) {
        return Ok(Outcome {
            lines: vec![format!(
                "the admin address {} is in use: stop kunlun-quote first; bars-refetch works on a stopped service",
                cfg.admin.bind
            )],
            code: 4,
        });
    }
    let stores = open_stores(cfg).await?;
    let result = match usable_primary(cfg, &stores).await {
        Ok(pool) => run(cfg, args, source, clock, progress, pool).await,
        Err(e) => Err(e),
    };
    close(stores).await;
    result
}

/// The primary store, once the buffer is known to hold no bars.
async fn usable_primary<'a>(cfg: &QuoteConfig, stores: &'a Stores) -> Result<&'a DbPool, QuoteError> {
    let db = |e: sqlx::Error| QuoteError::Db(e.to_string());
    let path = cfg.database.buffer.path.display();
    let replay = "start kunlun-quote once so that it replays the buffer into MySQL (/admin/db shows mode=mysql), stop it again, then run bars-refetch";
    match &stores.buffer {
        Some(buffer) => {
            let mut c = buffer.pool().acquire().await.map_err(db)?;
            let n = sql::count_bars(&mut c, None).await.map_err(db)?;
            if n > 0 {
                return Err(QuoteError::Db(format!(
                    "the buffer {path} holds {n} bars MySQL does not have yet: {replay}"
                )));
            }
        }
        None if cfg.database.buffered() && cfg.database.buffer.path.is_file() => {
            return Err(QuoteError::Db(format!(
                "the buffer {path} cannot be read ({}): {replay}",
                stores.notes.join("; ")
            )));
        }
        None => {}
    }
    stores.primary.as_ref().ok_or_else(|| {
        QuoteError::Db(format!(
            "bars-refetch needs the primary store: {}",
            stores.notes.join("; ")
        ))
    })
}

/// What became of a symbol's request.
enum Answer {
    /// The answer, with the instrument's price scale.
    Got(Fetched, u8),
    /// The source does not serve the symbol's exchange: nothing was sent.
    NotServed,
    /// Why there is no answer.
    Failed(String),
}

/// Note of a symbol the source does not serve.
const NOT_SERVED: &str = "skipped (not served)";

async fn run(
    cfg: &QuoteConfig,
    args: &RefetchArgs,
    kind: SourceKind,
    clock: &Clock,
    progress: &(dyn Fn(&str) + Sync),
    pool: &DbPool,
) -> Result<Outcome, QuoteError> {
    let db = |e: sqlx::Error| QuoteError::Db(e.to_string());
    let cna = &cfg.markets.cna;
    let params = cna.market_params();
    let tz = params.tz().map_err(QuoteError::Config)?;
    let period = cna.schedule.bar_period_s;
    let ends = bar_ends(&fetch_windows(&cna.sessions), period);
    let day_bars = ends.len();
    let close_time = ends.last().copied().unwrap_or(NaiveTime::MIN);
    let (source, label) = build_source(cfg, kind, clock)?;
    let name = source.name();
    let from_bars = match (args.bars, args.from) {
        (None, Some(from)) => bars_from(cfg, from, clock.now_us(), &tz)?,
        _ => None,
    };
    let asked = depth(args.bars, from_bars, source.max_bars().unwrap_or(u32::MAX));
    let replace = args.replace_set(kind);
    let mode = if args.dry_run {
        "dry-run"
    } else if args.yes {
        "write"
    } else {
        "plan"
    };
    let estimate = if args.from.is_none() {
        calendar_window_start(cfg, asked, clock.now_us(), &tz)?
    } else {
        None
    };
    let (lower, upper) = (args.from.or(estimate).unwrap_or(0), args.to.unwrap_or(u32::MAX));
    let named = !args.symbols.is_empty();
    let symbols = if named {
        args.symbols.clone()
    } else {
        let mut c = pool.pool().acquire().await.map_err(db)?;
        sql::bar_symbols_of_days(&mut c, period, lower, upper)
            .await
            .map_err(db)?
    };
    let head = format!(
        "bars-refetch mode={mode} source=\"{label}\" replace={} bars={asked} store=\"{}\"",
        replace.label(),
        store_label(cfg)
    );
    let instruments = CnaInstruments::load(cfg.instruments_path().as_deref(), &params).map_err(QuoteError::Config)?;
    let served = |symbol: &str| {
        instruments
            .resolve(symbol)
            .is_ok_and(|(exchange, _)| source.serves(exchange))
    };

    if !args.dry_run && !args.yes {
        return plan_only(
            pool,
            args,
            &head,
            &symbols,
            (lower, upper),
            estimate,
            period,
            (name, &served),
        )
        .await;
    }
    if symbols.is_empty() {
        let from = if lower == 0 { "-".to_string() } else { lower.to_string() };
        return Ok(Outcome {
            lines: vec![head, format!("# no stored bars from {from} on: nothing to do")],
            code: 0,
        });
    }

    // Requests.
    let total = symbols.len();
    let mut answers: Vec<(String, Answer)> = Vec::new();
    let mut last_start: Option<tokio::time::Instant> = None;
    for (i, symbol) in symbols.iter().enumerate() {
        let n = i + 1;
        let (exchange, scale) = match instruments.resolve(symbol) {
            Ok(v) => v,
            Err(v) => {
                let why = format!("not an A-share symbol ({v:?})");
                progress(&format!("bars-refetch: {n}/{total} {symbol} skipped: {why}"));
                answers.push((symbol.clone(), Answer::Failed(why)));
                continue;
            }
        };
        if !source.serves(exchange) {
            progress(&format!(
                "bars-refetch: {n}/{total} {symbol} {NOT_SERVED}: {name} does not serve {}",
                exchange.as_str()
            ));
            answers.push((symbol.clone(), Answer::NotServed));
            continue;
        }
        if let Some(t) = last_start {
            let gap = request_gap_ms(
                cna.schedule.min_interval_ms,
                cna.schedule.jitter_pct,
                rand::thread_rng().gen_range(0..=1_000),
            );
            tokio::time::sleep_until(t + Duration::from_millis(gap)).await;
        }
        last_start = Some(tokio::time::Instant::now());
        let req = BarFetch {
            symbol: symbol.clone(),
            exchange,
            period_s: period,
            datalen: asked,
            timeout_ms: cna.source.history_timeout_ms,
        };
        let started = Instant::now();
        let outcome = source.fetch(&req).await;
        let elapsed = started.elapsed().as_millis();
        let label = outcome.label();
        let answer = match outcome {
            FetchOutcome::Bars {
                bars,
                http_status,
                server_now_us,
                ..
            } => {
                let (judged, _) = clock_now(server_now_us, clock.now_us());
                let rules = BarRules::of(cna, scale).map_err(QuoteError::Config)?;
                let mut normalized = Vec::with_capacity(bars.len());
                let mut rejected = 0;
                for raw in &bars {
                    match normalize(raw, &rules, judged) {
                        Ok(x) => normalized.push(x),
                        Err(_) => {
                            rejected += 1;
                        }
                    }
                }
                let f = Fetched::of(normalized, bars.len(), rejected, asked, judged);
                let span = match (f.bars.keys().next(), f.bars.keys().next_back()) {
                    (Some(a), Some(b)) => format!(
                        " first={} last={}",
                        local_minute(*a, &tz).replace(' ', "T"),
                        local_minute(*b, &tz).replace(' ', "T")
                    ),
                    _ => String::new(),
                };
                progress(
                    &format!(
                        "bars-refetch: {n}/{total} {symbol} outcome=ok http={http_status} elapsed.ms={elapsed} bars={} complete={} rejected={rejected}{span}",
                        f.sent,
                        f.bars.len()
                    )
                );
                Answer::Got(f, scale)
            }
            FetchOutcome::Empty { http_status } => {
                progress(&format!(
                    "bars-refetch: {n}/{total} {symbol} outcome=empty http={http_status} elapsed.ms={elapsed}"
                ));
                Answer::Got(
                    Fetched {
                        judged_us: clock.now_us(),
                        ..Fetched::default()
                    },
                    scale,
                )
            }
            FetchOutcome::Unknown { http_status } => {
                progress(&format!(
                    "bars-refetch: {n}/{total} {symbol} outcome=unknown http={http_status} elapsed.ms={elapsed}"
                ));
                Answer::Failed(format!(
                    "unknown http={http_status}: the source does not know the symbol"
                ))
            }
            FetchOutcome::Anomaly {
                kind,
                http_status,
                detail,
            } => {
                let why = format!(
                    "{label} kind={} http={http_status} detail=\"{}\"",
                    kind.as_str(),
                    snippet(&detail).replace('"', "'")
                );
                progress(&format!(
                    "bars-refetch: {n}/{total} {symbol} outcome={why} elapsed.ms={elapsed}"
                ));
                Answer::Failed(why)
            }
        };
        answers.push((symbol.clone(), answer));
    }

    // Range.
    let answered: Vec<&Fetched> = answers
        .iter()
        .filter_map(|(_, a)| match a {
            Answer::Got(f, _) => Some(f),
            _ => None,
        })
        .collect();
    let mut lines = vec![head];
    if answered.is_empty() && !answers.iter().any(|(_, a)| matches!(a, Answer::Failed(_))) {
        // The source serves none of the symbols: nothing was sent.
        lines.push(table_head());
        for (symbol, _) in &answers {
            lines.push(table_row(symbol, Some(&Counts::default()), 0, NOT_SERVED));
        }
        lines.push(table_row(
            "total",
            Some(&Counts::default()),
            0,
            &format!("compared 0, skipped {}, failed 0", answers.len()),
        ));
        lines.push(format!("# {name} serves none of these symbols: nothing to do"));
        return Ok(Outcome { lines, code: 0 });
    }
    let to = args.to.or_else(|| {
        answered
            .iter()
            .filter_map(|f| newest_closed_day(f, |d| day_close_us(d, close_time, &tz), cna.schedule.final_settle_s))
            .max()
    });
    let from = args.from.or_else(|| default_from(&answered, day_bars));
    let (Some(from), Some(to)) = (from, to) else {
        lines.push(format!(
            "# the answers hold no {} to tell the range from; give --from and --to",
            if to.is_none() {
                "trading day that is over"
            } else {
                "whole trading day"
            }
        ));
        return Ok(Outcome {
            lines: with_failures(lines, &answers),
            code: 5,
        });
    };
    if from > to {
        lines.push(format!(
            "# the range {from}..{to} is empty: the answers end before it starts"
        ));
        return Ok(Outcome {
            lines: with_failures(lines, &answers),
            code: 5,
        });
    }
    lines[0] = format!("{} from={from} to={to}", lines[0]);
    lines.push(match args.from {
        Some(_) => format!("# from {from}: --from"),
        None => {
            let start = answered
                .iter()
                .filter(|f| f.cut && oldest_whole_day(f, day_bars) == Some(from))
                .filter_map(|f| f.bars.keys().next())
                .min();
            match start {
                Some(s) => format!("# from {from}: the oldest trading day the answers hold whole (the source's {asked}-bar window starts {})", local_minute(*s, &tz)),
                None => format!("# from {from}: the oldest trading day the answers hold whole (no answer reached the source's {asked} bars)"),
            }
        }
    });
    lines.push(match args.to {
        Some(_) => format!("# to {to}: --to"),
        None => {
            let judged = answered.iter().map(|f| f.judged_us).max().unwrap_or(0);
            format!(
                "# to {to}: the newest trading day complete by the source's clock ({})",
                local_second(judged, &tz)
            )
        }
    });

    // Comparison and writes.
    lines.push(table_head());
    let now = clock.now_us();
    let mut totals = Counts::default();
    let (mut failed, mut done, mut skipped) = (0_u64, 0_u64, 0_u64);
    let mut diffs: Vec<PriceDiff> = Vec::new();
    for (symbol, answer) in &answers {
        let (fetched, scale) = match answer {
            Answer::Got(f, scale) => (f, scale),
            Answer::NotServed => {
                skipped += 1;
                lines.push(table_row(symbol, Some(&Counts::default()), 0, NOT_SERVED));
                continue;
            }
            Answer::Failed(why) => {
                failed += 1;
                lines.push(table_row(symbol, None, 1, why));
                continue;
            }
        };
        let in_range: BTreeMap<i64, Normalized> = fetched
            .bars
            .iter()
            .filter(|(_, n)| (from..=to).contains(&n.trading_day))
            .map(|(e, n)| (*e, n.clone()))
            .collect();
        let compare = Compare {
            symbol,
            period_s: period,
            scale: *scale,
            source: name,
            replace: &replace,
            now_us: now,
        };
        match apply(pool, &compare, &in_range, (from, to), !named, args.yes).await {
            Ok(Some(plan)) => {
                done += 1;
                totals.add(&plan.counts);
                diffs.extend(plan.diffs);
                let note = if fetched.rejected > 0 {
                    format!("rejected={}", fetched.rejected)
                } else {
                    String::new()
                };
                lines.push(table_row(symbol, Some(&plan.counts), 0, &note));
            }
            Ok(None) => {
                skipped += 1;
                lines.push(table_row(
                    symbol,
                    Some(&Counts::default()),
                    0,
                    "skipped: no stored bars in the range",
                ));
            }
            Err(e) => {
                lines.push(format!(
                    "# store error at {symbol}: {e}; the symbols listed before it are {}",
                    if args.yes { "written" } else { "compared" }
                ));
                return Ok(Outcome { lines, code: 6 });
            }
        }
    }
    let summary = format!(
        "{} {done}, skipped {skipped}, failed {failed}",
        if args.yes { "written" } else { "compared" }
    );
    lines.push(table_row("total", Some(&totals), failed, &summary));

    if args.dry_run {
        diffs.sort_by(|a, b| {
            b.bp.abs()
                .total_cmp(&a.bp.abs())
                .then_with(|| a.symbol.cmp(&b.symbol))
                .then(a.bar_end_us.cmp(&b.bar_end_us))
        });
        if diffs.is_empty() {
            lines.push("# no price would change".into());
        } else {
            lines.push(format!(
                "largest price differences of the bars that would change (of {}):",
                diffs.len()
            ));
            lines.push(format!(
                "  {:<8} {:<16}  {:<5}  {:>10}  {:>10}  {:>8}  {}",
                "symbol", "bar end", "price", "stored", "new", "bp", "stored source"
            ));
            for d in diffs.iter().take(TOP_DIFFS) {
                lines.push(format!(
                    "  {:<8} {:<16}  {:<5}  {:>10}  {:>10}  {:>8.1}  {}",
                    d.symbol,
                    local_minute(d.bar_end_us, &tz),
                    d.field,
                    d.stored,
                    d.fetched,
                    d.bp,
                    d.stored_source
                ));
            }
        }
        lines.push("# nothing written; run again with --yes, the service still stopped, to write these changes".into());
    } else {
        lines.push(
            "# start kunlun-quote again: it loads the rewritten bars of the previous and the current trading day"
                .into(),
        );
    }
    Ok(Outcome {
        lines,
        code: if failed > 0 { 5 } else { 0 },
    })
}

/// `lines` with one table line per symbol whose request failed.
fn with_failures(mut lines: Vec<String>, answers: &[(String, Answer)]) -> Vec<String> {
    let failed: Vec<(&String, &String)> = answers
        .iter()
        .filter_map(|(symbol, a)| match a {
            Answer::Failed(why) => Some((symbol, why)),
            _ => None,
        })
        .collect();
    if !failed.is_empty() {
        lines.push(table_head());
        for (symbol, why) in failed {
            lines.push(table_row(symbol, None, 1, why));
        }
    }
    lines
}

/// Compare one symbol's stored bars of `range` with `fetched` and, with `write`, write the plan,
/// all in one transaction; `None` when `skip_empty` and nothing of the range is stored.
async fn apply(
    pool: &DbPool,
    c: &Compare<'_>,
    fetched: &BTreeMap<i64, Normalized>,
    range: (u32, u32),
    skip_empty: bool,
    write: bool,
) -> Result<Option<SymbolPlan>, sqlx::Error> {
    let mut tx = pool.pool().begin().await?;
    let stored = sql::bars_of_days(&mut tx, c.symbol, c.period_s, range.0, range.1).await?;
    if stored.is_empty() && skip_empty {
        tx.rollback().await?;
        return Ok(None);
    }
    let plan = plan_symbol(c, &stored, fetched);
    if !write {
        tx.rollback().await?;
        return Ok(Some(plan));
    }
    let d = pool.dialect();
    for row in &plan.writes {
        sql::upsert_bar(&mut tx, d, row).await?;
    }
    tx.commit().await?;
    Ok(Some(plan))
}

/// Without `--dry-run` or `--yes`: the symbols and their stored bars of the days they come from,
/// by source, those the source (`name`) does not serve (`served`) marked; nothing is sent (exit
/// code 2).
#[allow(clippy::too_many_arguments)]
async fn plan_only(
    pool: &DbPool,
    args: &RefetchArgs,
    head: &str,
    symbols: &[String],
    (lower, upper): (u32, u32),
    estimate: Option<u32>,
    period: u32,
    (name, served): (&str, &dyn Fn(&str) -> bool),
) -> Result<Outcome, QuoteError> {
    let db = |e: sqlx::Error| QuoteError::Db(e.to_string());
    let mut lines = vec![head.to_string()];
    let from = match (args.from, estimate) {
        (Some(f), _) => format!("{f} (--from)"),
        (None, Some(e)) => format!("the oldest trading day the answers hold whole (about {e} by the calendar)"),
        (None, None) => "the oldest trading day the answers hold whole".to_string(),
    };
    let to = args.to.map_or_else(
        || "the newest trading day complete by the source's clock".to_string(),
        |t| format!("{t} (--to)"),
    );
    lines.push(format!("# range: from {from} to {to}"));
    lines.push(format!("{:<8} {:>8}  {}", "symbol", "stored", "by source"));
    let mut c = pool.pool().acquire().await.map_err(db)?;
    let mut not_served = 0usize;
    for symbol in symbols {
        let rows = sql::bars_of_days(&mut c, symbol, period, lower, upper)
            .await
            .map_err(db)?;
        let mut by: BTreeMap<&str, usize> = BTreeMap::new();
        for r in &rows {
            *by.entry(r.source.as_str()).or_default() += 1;
        }
        let sources: Vec<String> = by.iter().map(|(s, n)| format!("{s}={n}")).collect();
        let note = if served(symbol) {
            String::new()
        } else {
            not_served += 1;
            format!("  ({NOT_SERVED})")
        };
        lines.push(
            format!("{symbol:<8} {:>8}  {}{note}", rows.len(), sources.join(" "))
                .trim_end()
                .to_string(),
        );
    }
    drop(c);
    let since = if lower == 0 {
        String::new()
    } else {
        format!(" from {lower} on")
    };
    let skipped = if not_served > 0 {
        format!(" ({not_served} not served by {name}: no request)")
    } else {
        String::new()
    };
    lines.push(format!(
        "# {} symbols{}{skipped}; nothing was sent",
        symbols.len(),
        if args.symbols.is_empty() {
            format!(" with stored bars{since}")
        } else {
            " named by --symbol".to_string()
        }
    ));
    lines.push("# run again with --dry-run to see the changes (one request per symbol, nothing written), or with --yes to write them; keep kunlun-quote stopped until it is done".into());
    Ok(Outcome { lines, code: 2 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markets::cna::source::RawBar;
    use kunlun_common::market::MarketParams;

    fn tz() -> Tz {
        "Asia/Shanghai".parse().unwrap()
    }

    /// Shanghai wall time as UTC microseconds.
    fn sh(d: u32, h: u32, m: u32) -> i64 {
        tz().with_ymd_and_hms(2026, 11, d, h, m, 0)
            .single()
            .unwrap()
            .timestamp_micros()
    }

    fn rules() -> BarRules {
        let params = MarketParams::cna_default();
        BarRules {
            period_s: 300,
            price_scale: 2,
            final_settle_s: 30,
            windows: fetch_windows(&params.sessions),
            tz: params.tz().unwrap(),
            params,
        }
    }

    /// The bar ends of trading days `days` (of November 2026), oldest first.
    fn ends_of(days: &[u32]) -> Vec<i64> {
        let times = bar_ends(&fetch_windows(&MarketParams::cna_default().sessions), 300);
        days.iter()
            .flat_map(|d| {
                times.iter().map(move |t| {
                    tz().from_local_datetime(&chrono::NaiveDate::from_ymd_opt(2026, 11, *d).unwrap().and_time(*t))
                        .single()
                        .unwrap()
                        .timestamp_micros()
                })
            })
            .collect()
    }

    fn norm(end: i64, close: &str, judged: i64) -> Normalized {
        let raw = RawBar {
            bar_end_us: end,
            open: "10.00".into(),
            high: "10.10".into(),
            low: "9.90".into(),
            close: close.into(),
            volume: 1_000,
        };
        normalize(&raw, &rules(), judged).unwrap()
    }

    /// An answer of the bars ending at `ends`, judged at `judged`.
    fn answer(ends: &[i64], judged: i64, asked: u32) -> Fetched {
        Fetched::of(
            ends.iter().map(|e| norm(*e, "10.05", judged)),
            ends.len(),
            0,
            asked,
            judged,
        )
    }

    fn stored(end: i64, close: &str, source: &str, rev: u32, is_final: bool) -> BarRow {
        BarRow {
            symbol: "600519".into(),
            period_s: 300,
            trading_day: 20261116,
            bar: CnaBar {
                bar_end_us: end,
                open: "10.000".into(),
                high: "10.10".into(),
                low: "9.9".into(),
                close: close.into(),
                volume: 1_000,
                is_final,
                rev,
            },
            source: source.into(),
            first_seen_us: 7,
            updated_us: 8,
        }
    }

    #[test]
    fn arguments() {
        assert_eq!(Replace::parse("all"), Ok(Replace::All));
        assert_eq!(
            Replace::parse("sina, eastmoney,sina"),
            Ok(Replace::Sources(vec!["sina".into(), "eastmoney".into()]))
        );
        assert!(Replace::parse("sina,").is_err());
        assert!(Replace::parse("qq").is_err());
        assert_eq!(Replace::default().label(), "sina");
        assert_eq!(Replace::parse("sina,file").unwrap().label(), "sina,file");
        let sina = Replace::default();
        assert!(sina.covers("sina", "tencent") && !sina.covers("eastmoney", "tencent"));
        assert!(
            !Replace::All.covers("tencent", "tencent"),
            "never the refetch source itself"
        );
        assert!(Replace::All.covers("eastmoney", "tencent") && Replace::All.covers("file", "tencent"));
        assert!(!Replace::parse("sina,tencent").unwrap().covers("tencent", "tencent"));
        assert_eq!(parse_day_arg("--from", "20261026"), Ok(20261026));
        for bad in ["2026-10-26", "20261326", "x", ""] {
            assert!(parse_day_arg("--to", bad).is_err(), "{bad}");
        }
        assert_eq!(parse_source("eastmoney"), Ok(SourceKind::Eastmoney));
        assert_eq!(parse_source("sse"), Ok(SourceKind::Sse));
        assert!(parse_source("file").is_err() && parse_source("qq").is_err());
        assert_eq!(parse_bars("2400"), Ok(2_400));
        for bad in ["0", "-1", "x", ""] {
            assert!(parse_bars(bad).is_err(), "{bad}");
        }
        assert!(RefetchArgs {
            bars: Some(0),
            ..RefetchArgs::default()
        }
        .check()
        .is_err());
        assert_eq!(
            parse_symbols(&["600519,000001".into(), "600519".into(), " 688981 ".into()]),
            ["600519", "000001", "688981"]
        );
        let ok = RefetchArgs {
            symbols: vec!["600519".into()],
            from: Some(20261026),
            to: Some(20261116),
            ..RefetchArgs::default()
        };
        assert_eq!(ok.check(), Ok(()));
        assert!(RefetchArgs {
            symbols: vec!["60051".into()],
            ..RefetchArgs::default()
        }
        .check()
        .is_err());
        assert!(RefetchArgs {
            from: Some(20261117),
            to: Some(20261116),
            ..RefetchArgs::default()
        }
        .check()
        .is_err());
        assert!(RefetchArgs {
            dry_run: true,
            yes: true,
            ..RefetchArgs::default()
        }
        .check()
        .is_err());
        assert!(RefetchArgs {
            source: Some(SourceKind::File),
            ..RefetchArgs::default()
        }
        .check()
        .is_err());
        assert_eq!(
            RefetchArgs::default().check(),
            Ok(()),
            "without --source the configuration decides"
        );
    }

    /// Without `--source` the primary source of the configuration is asked when it is an HTTP
    /// source; the `file` primary of the templates asks for `--source`.
    #[test]
    fn the_source_defaults_to_the_primary_http_source() {
        let mut cfg = QuoteConfig::default();
        assert_eq!(cfg.markets.cna.source.kind, SourceKind::File);
        let err = RefetchArgs::default().source_in(&cfg).unwrap_err();
        assert!(
            err.contains("needs --source") && err.contains("kind = \"file\""),
            "{err}"
        );
        assert_eq!(
            RefetchArgs {
                source: Some(SourceKind::Sse),
                ..RefetchArgs::default()
            }
            .source_in(&cfg),
            Ok(SourceKind::Sse)
        );
        for kind in [SourceKind::Tencent, SourceKind::Eastmoney, SourceKind::Sina] {
            cfg.markets.cna.source.kind = kind;
            assert_eq!(RefetchArgs::default().source_in(&cfg), Ok(kind), "{kind:?}");
            assert_eq!(
                RefetchArgs {
                    source: Some(SourceKind::Sse),
                    ..RefetchArgs::default()
                }
                .source_in(&cfg),
                Ok(SourceKind::Sse),
                "--source wins"
            );
        }
        cfg.markets.cna.source.kind = SourceKind::Scripted;
        assert!(RefetchArgs::default().source_in(&cfg).is_err());
    }

    /// The exchange's bars are an authority: a vendor refetch keeps them unless `--replace` names
    /// `sse`, `all` leaves them out; a refetch from `sse` rewrites every other source by default.
    #[test]
    fn the_exchange_source_is_an_authority() {
        assert!(
            !Replace::All.covers("sse", "tencent"),
            "all leaves the exchange's bars alone"
        );
        assert!(!Replace::default().covers("sse", "tencent"));
        assert!(
            Replace::parse("sse").unwrap().covers("sse", "tencent"),
            "named, they are rewritten"
        );
        assert!(Replace::parse("sina,sse").unwrap().covers("sse", "eastmoney"));
        assert!(
            !Replace::parse("sse").unwrap().covers("sse", "sse"),
            "never the refetch source itself"
        );
        let by_sse = Replace::default_for(SourceKind::Sse);
        assert_eq!(by_sse.label(), "tencent,eastmoney,sina,file,scripted");
        assert!(["tencent", "eastmoney", "sina", "file", "scripted"]
            .iter()
            .all(|s| by_sse.covers(s, "sse")));
        assert_eq!(Replace::default_for(SourceKind::Tencent), Replace::default());
        assert_eq!(RefetchArgs::default().replace_set(SourceKind::Sse), by_sse);
        assert_eq!(
            RefetchArgs {
                replace: Some(Replace::All),
                ..RefetchArgs::default()
            }
            .replace_set(SourceKind::Sse),
            Replace::All
        );
        assert_eq!(
            RefetchArgs::default().replace_set(SourceKind::Tencent),
            Replace::default()
        );
        // The table with exchange bars stored: a Tencent refetch keeps them all.
        let ends = ends_of(&[16]);
        let judged = sh(16, 15, 16);
        let fetched: BTreeMap<i64, Normalized> = ends[..4].iter().map(|e| (*e, norm(*e, "10.05", judged))).collect();
        let rows = vec![
            stored(ends[0], "10.06", "sse", 3, true),
            stored(ends[1], "10.05", "sse", 2, true),
            stored(ends[2], "10.05", "tencent", 1, true),
            stored(ends[3], "10.05", "sina", 1, true),
        ];
        let c = Compare {
            symbol: "600519",
            period_s: 300,
            scale: 2,
            source: "tencent",
            replace: &Replace::All,
            now_us: 99,
        };
        let plan = plan_symbol(&c, &rows, &fetched);
        assert_eq!(
            plan.counts,
            Counts {
                relabeled: 1,
                kept: 3,
                ..Counts::default()
            },
            "only Sina's bar moves; the exchange's stay"
        );
        let named = Replace::parse("sse").unwrap();
        let plan = plan_symbol(
            &Compare {
                replace: &named,
                ..c.clone()
            },
            &rows,
            &fetched,
        );
        assert_eq!(
            plan.counts,
            Counts {
                changed: 1,
                relabeled: 1,
                kept: 2,
                ..Counts::default()
            }
        );
        // From the exchange: Tencent's and Sina's identical bars relabeled, its own kept or changed.
        let fetched_sse: BTreeMap<i64, Normalized> =
            ends[..4].iter().map(|e| (*e, norm(*e, "10.05", judged))).collect();
        let plan = plan_symbol(
            &Compare {
                source: "sse",
                replace: &by_sse,
                ..c.clone()
            },
            &rows,
            &fetched_sse,
        );
        assert_eq!(
            plan.counts,
            Counts {
                changed: 1,
                relabeled: 2,
                kept: 1,
                ..Counts::default()
            }
        );
        assert!(plan.writes.iter().all(|w| w.source == "sse"));
        assert_eq!(
            plan.writes
                .iter()
                .map(|w| (w.bar.bar_end_us, w.bar.rev))
                .collect::<Vec<_>>(),
            [(ends[0], 4), (ends[2], 2), (ends[3], 2)]
        );
    }

    /// `--bars` within the source's limit; without it, the bars from `--from` on; else 800.
    #[test]
    fn the_depth_of_a_request() {
        assert_eq!(depth(None, None, 800), 800, "Tencent's whole window");
        assert_eq!(depth(None, None, 11_999), DEFAULT_DEPTH, "no 250-day insert by default");
        assert_eq!(depth(None, None, 300), 300);
        assert_eq!(depth(Some(2_400), None, 11_999), 2_400);
        assert_eq!(
            depth(Some(20_000), Some(48), 11_999),
            11_999,
            "--bars wins, within the limit"
        );
        assert_eq!(depth(None, Some(5_000), 11_999), 5_000);
        assert_eq!(depth(None, Some(5_000), 800), 800);
        assert_eq!(depth(Some(1), None, 0), 1);
        // From a Monday to the next Monday after the close: six trading days, plus one.
        let mut cfg = QuoteConfig::default();
        cfg.markets.cna.holidays_file = std::path::PathBuf::new();
        assert_eq!(bars_from(&cfg, 20261109, sh(16, 15, 30), &tz()).unwrap(), Some(7 * 48));
        assert_eq!(
            bars_from(&cfg, 20261116, sh(16, 10, 0), &tz()).unwrap(),
            Some(6 + 48),
            "during the session: the bars so far"
        );
        assert_eq!(
            bars_from(&cfg, 20261117, sh(16, 15, 30), &tz()).unwrap(),
            Some(48),
            "a day not begun"
        );
        assert_eq!(bars_from(&cfg, 0, sh(16, 15, 30), &tz()).unwrap(), None);
    }

    #[test]
    fn requests_keep_their_distance() {
        assert_eq!(request_gap_ms(1_000, 20, 0), 1_000, "never closer than min_interval_ms");
        assert_eq!(request_gap_ms(1_000, 20, 500), 1_100);
        assert_eq!(request_gap_ms(1_000, 20, 1_000), 1_200);
        assert_eq!(request_gap_ms(1_000, 20, 5_000), 1_200, "at most jitter_pct more");
        assert_eq!(request_gap_ms(50, 0, 1_000), 50);
    }

    /// The range of the answers: whole days only at the old end, days that are over at the new
    /// end, the window's limit deciding which answers count.
    #[test]
    fn the_range_follows_the_answers() {
        let after = sh(16, 15, 16);
        let close = |d: u32| day_close_us(d, NaiveTime::from_hms_opt(15, 0, 0).unwrap(), &tz());
        // 13 Nov from 10:55 (the window starts inside it), 16 Nov whole: the limit was reached.
        let mut ends = ends_of(&[13]).split_off(16);
        ends.extend(ends_of(&[16]));
        let full = answer(&ends, after, u32::try_from(ends.len()).unwrap());
        assert!(full.cut);
        assert_eq!(oldest_whole_day(&full, 48), Some(20261116));
        assert_eq!(newest_closed_day(&full, close, 30), Some(20261116));
        // During 16 Nov: the forming bar is no bar of the answer, and the day is not over.
        let mut during = ends_of(&[13]);
        during.extend(ends_of(&[16]).into_iter().take(6));
        let at_1000 = sh(16, 10, 0);
        let f = answer(&during, at_1000, 800);
        assert_eq!((f.bars.len(), f.cut), (53, false), "the 10:00 bar is still forming");
        assert_eq!(newest_closed_day(&f, close, 30), Some(20261113));
        assert_eq!(oldest_whole_day(&f, 48), Some(20261113));
        // The day is over 30 s after its last bar.
        assert_eq!(
            newest_closed_day(&answer(&ends_of(&[16]), sh(16, 15, 0) + 29_000_000, 800), close, 30),
            None
        );
        assert_eq!(
            newest_closed_day(&answer(&ends_of(&[16]), sh(16, 15, 0) + 30_000_000, 800), close, 30),
            Some(20261116)
        );
        // Over several answers: those cut by the limit decide (the latest of their oldest whole
        // days); a suspended symbol's longer window and a new listing's short history do not.
        let mut long = ends_of(&[12]);
        long.extend(ends_of(&[13, 16]).into_iter().skip(10));
        let suspended = answer(&long, after, u32::try_from(long.len()).unwrap());
        let listed = answer(&ends_of(&[16]), after, 800);
        assert_eq!(default_from(&[&full, &suspended, &listed], 48), Some(20261116));
        assert_eq!(oldest_whole_day(&suspended, 48), Some(20261112));
        // No answer reached the limit: everything the source has, the earliest whole day.
        let all = answer(&ends_of(&[12, 13]), after, 800);
        assert_eq!(default_from(&[&listed, &all], 48), Some(20261112));
        // No whole day at all.
        assert_eq!(default_from(&[&answer(&ends_of(&[16])[..3], after, 800)], 48), None);
        assert_eq!(default_from(&[], 48), None);
    }

    /// The table of the module documentation, row by row.
    #[test]
    fn each_stored_bar_is_classified() {
        let ends = ends_of(&[16]);
        let judged = sh(16, 15, 16);
        let fetched: BTreeMap<i64, Normalized> = ends[..7].iter().map(|e| (*e, norm(*e, "10.05", judged))).collect();
        let rows = vec![
            stored(ends[0], "10.050", "sina", 3, true), // same values at another scale: relabeled
            stored(ends[1], "10.06", "sina", 2, true),  // changed
            stored(ends[2], "10.05", "sina", 1, false), // same values, not complete: changed
            stored(ends[3], "10.05", "tencent", 4, true), // the refetch source, same: kept
            stored(ends[4], "10.04", "tencent", 4, true), // the refetch source, other values: changed
            stored(ends[5], "10.07", "eastmoney", 2, true), // not to replace: kept
            // ends[6] not stored: inserted
            stored(ends[7], "10.05", "sina", 2, true), // not in the answer: unavailable
        ];
        let replace = Replace::default();
        let c = Compare {
            symbol: "600519",
            period_s: 300,
            scale: 2,
            source: "tencent",
            replace: &replace,
            now_us: 99,
        };
        let plan = plan_symbol(&c, &rows, &fetched);
        assert_eq!(
            plan.counts,
            Counts {
                changed: 3,
                relabeled: 1,
                inserted: 1,
                kept: 2,
                unavailable: 1
            }
        );
        let written: Vec<(i64, u32, &str, bool, i64, i64)> = plan
            .writes
            .iter()
            .map(|w| {
                (
                    w.bar.bar_end_us,
                    w.bar.rev,
                    w.source.as_str(),
                    w.bar.is_final,
                    w.first_seen_us,
                    w.updated_us,
                )
            })
            .collect();
        assert_eq!(
            written,
            vec![
                (ends[0], 4, "tencent", true, 7, 99),
                (ends[1], 3, "tencent", true, 7, 99),
                (ends[2], 2, "tencent", true, 7, 99),
                (ends[4], 5, "tencent", true, 7, 99),
                (ends[6], 1, "tencent", true, 99, 99)
            ]
        );
        assert!(plan
            .writes
            .iter()
            .all(|w| w.bar.close == "10.05" && w.trading_day == 20261116));
        // A price difference per bar that changes in price, the largest of its four.
        let diffs: Vec<(i64, &str, &str, &str, String)> = plan
            .diffs
            .iter()
            .map(|d| {
                (
                    d.bar_end_us,
                    d.field,
                    d.stored.as_str(),
                    d.stored_source.as_str(),
                    format!("{:.1}", d.bp),
                )
            })
            .collect();
        assert_eq!(
            diffs,
            vec![
                (ends[1], "close", "10.06", "sina", "-9.9".to_string()),
                (ends[4], "close", "10.04", "tencent", "10.0".to_string())
            ]
        );
        // Every other source replaced.
        let plan = plan_symbol(
            &Compare {
                replace: &Replace::All,
                ..c.clone()
            },
            &rows,
            &fetched,
        );
        assert_eq!(
            plan.counts,
            Counts {
                changed: 4,
                relabeled: 1,
                inserted: 1,
                kept: 1,
                unavailable: 1
            }
        );
        // Nothing stored: every bar inserted.
        assert_eq!(
            plan_symbol(&c, &[], &fetched).counts,
            Counts {
                inserted: 7,
                ..Counts::default()
            }
        );
        assert_eq!(
            largest_change(&rows[1].bar, &fetched[&ends[1]].bar).map(|x| x.0),
            Some("close")
        );
        assert_eq!(basis_points("0", "1"), None);
    }

    #[test]
    fn table_lines() {
        assert_eq!(
            table_head(),
            "symbol    changed relabeled inserted    kept unavailable failed  note"
        );
        let c = Counts {
            changed: 12,
            relabeled: 30,
            inserted: 0,
            kept: 6,
            unavailable: 1,
        };
        assert_eq!(
            table_row("600519", Some(&c), 0, ""),
            "600519         12        30        0       6           1      0"
        );
        assert_eq!(
            table_row("601318", None, 1, "anomaly"),
            "601318          -         -        -       -           -      1  anomaly"
        );
    }
}
