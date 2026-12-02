//! Checks of a parsed year and the decision whether to apply it.
//!
//! # Rules
//!
//! | [`Rule`] | Check | Where |
//! |---|---|---|
//! | `V1` | Every closed date is in the notice year, or in late December (from the 21st) of the year before | [`check_sections`], [`check_dates`] |
//! | `V2` | Every stated weekday is the real weekday of its date | [`check_sections`] |
//! | `V3` | Every closure states a reopening day, and it is the first weekday after the closure that the notice does not close | [`check_sections`] |
//! | `V4` | The year has 10 to 25 weekday holidays | [`check_notice`], [`check_dates`] |
//! | `V5` | At least 6 closures (for a date list: groups of holidays joined across weekends), and 1 January is closed | [`check_notice`], [`check_dates`] |
//! | `V6` | No weekday is closed twice; no stated weekend closure is a weekday; a date list holds no weekend day | [`check_sections`], [`check_dates`] |
//! | `V7` | SZSE has published all twelve months of the year and its weekday closures equal the SSE holidays | [`cross_check`] |
//! | `V8` | A new version of an applied year removes no date | [`diff`], [`decide`] |
//! | `V9` | A version with the dates of the applied version is not written again | [`diff`], [`decide`] |
//!
//! An annual notice gets [`check_notice`] (`V1`–`V6`); a single-holiday notice covers one holiday
//! and gets [`check_sections`] (`V1`–`V3`, `V6`); a list of dates (an administrator's import) gets
//! [`check_dates`].
//!
//! # Decision
//!
//! [`decide`] takes the first matching row:
//!
//! | Year | Input | [`Decision`] |
//! |---|---|---|
//! | any | a `V1`–`V6` violation | `Rejected` |
//! | applied | dates removed (`V8`) | `PendingAdmin(Shrinks)` |
//! | applied | dates added | `PendingAdmin(Changed)` |
//! | applied | same dates, applied version from SSE (`V9`) | `Unchanged` |
//! | applied | same dates, applied version from the holiday file or an import, SZSE agrees | `SourceUpgrade`: an SSE version replaces it; the effective calendar does not change |
//! | applied | same dates, from the holiday file or an import, SZSE differs | `PendingAdmin(SzseMismatch)` |
//! | applied | same dates, from the holiday file or an import, SZSE not published, unreachable or not checked | `Unchanged` (the next run tries again) |
//! | new | `auto_apply = never` | `PendingAdmin(AutoApplyOff)` |
//! | new | SZSE agrees (`V7`) | `AutoApply` |
//! | new | SZSE has not published every month | `WaitSzse` |
//! | new | SZSE unreachable | `PendingAdmin(SzseUnavailable)` |
//! | new | SZSE differs | `PendingAdmin(SzseMismatch)` |
//! | new | not cross-checked | `PendingAdmin(NotCrossChecked)` |
//!
//! `auto_apply` only governs years without an applied version: a source upgrade never changes the
//! effective calendar.

use std::collections::BTreeSet;
use std::fmt;

use chrono::{Datelike, Duration, NaiveDate};
use serde::{Deserialize, Serialize};

use super::sse::ParsedNotice;
use super::szse::{self, SzseMonth, SzseYear};
use super::{is_weekday, ymd, RevisionSource};

/// Fewest weekday holidays of a year.
pub const MIN_WEEKDAY_HOLIDAYS: usize = 10;
/// Most weekday holidays of a year.
pub const MAX_WEEKDAY_HOLIDAYS: usize = 25;
/// Fewest closures of an annual notice.
pub const MIN_SECTIONS: usize = 6;
/// First December day of the year before that a notice may close.
pub const LATE_DECEMBER_FROM: u32 = 21;
/// Longest [`summarize`] text (characters).
pub const MAX_REASON_CHARS: usize = 256;

/// A rule of the module table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Rule {
    /// Dates within the notice year
    V1,
    /// Stated weekdays are right
    V2,
    /// Reopening days are right
    V3,
    /// 10 to 25 weekday holidays
    V4,
    /// At least 6 closures and 1 January closed
    V5,
    /// No date twice, no weekday given as a weekend closure
    V6,
    /// SZSE agrees
    V7,
    /// An applied year does not shrink
    V8,
    /// An unchanged version is not written again
    V9,
}

impl Rule {
    /// `V1` … `V9`.
    pub const fn code(self) -> &'static str {
        match self {
            Rule::V1 => "V1",
            Rule::V2 => "V2",
            Rule::V3 => "V3",
            Rule::V4 => "V4",
            Rule::V5 => "V5",
            Rule::V6 => "V6",
            Rule::V7 => "V7",
            Rule::V8 => "V8",
            Rule::V9 => "V9",
        }
    }
}

/// A failed check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    /// The rule
    pub rule: Rule,
    /// What failed, in English
    pub detail: String,
}

impl Violation {
    fn new(rule: Rule, detail: impl Into<String>) -> Self {
        Self {
            rule,
            detail: detail.into(),
        }
    }
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.rule.code(), self.detail)
    }
}

/// `V1`, `V2`, `V3` and `V6` of a parsed notice, ordered by rule.
pub fn check_sections(n: &ParsedNotice) -> Vec<Violation> {
    let mut out = Vec::new();
    let outside: BTreeSet<NaiveDate> = n
        .sections
        .iter()
        .flat_map(|s| s.days.iter().chain(&s.weekend))
        .copied()
        .filter(|d| !in_notice_year(n.year, *d))
        .collect();
    for d in outside {
        out.push(Violation::new(
            Rule::V1,
            format!("{d} is outside {} and late December of {}", n.year, n.year - 1),
        ));
    }
    for m in &n.weekday_mismatches {
        let detail = match m.stated {
            Some(stated) => format!("{} is stated as {stated} but is a {}", m.date, m.actual),
            None => format!("{} has no stated weekday (it is a {})", m.date, m.actual),
        };
        out.push(Violation::new(Rule::V2, detail));
    }
    for s in &n.sections {
        let last = s.last_day();
        let expected = first_open_weekday_after(last, &n.weekdays);
        match s.reopen {
            None => {
                out.push(Violation::new(
                    Rule::V3,
                    format!("the closure ending {last} states no reopening day (expected {expected})"),
                ));
            }
            Some(reopen) if reopen != expected => {
                out.push(Violation::new(
                    Rule::V3,
                    format!("the closure ending {last} reopens on {reopen}, expected {expected}"),
                ));
            }
            Some(_) => {}
        }
    }
    for d in &n.duplicates {
        out.push(Violation::new(Rule::V6, format!("{d} is closed twice")));
    }
    let weekend_weekdays: BTreeSet<NaiveDate> = n
        .sections
        .iter()
        .flat_map(|s| s.weekend.iter().copied())
        .filter(|d| is_weekday(*d))
        .collect();
    for d in weekend_weekdays {
        out.push(Violation::new(
            Rule::V6,
            format!("{d} is given as a weekend closure but is a weekday"),
        ));
    }
    out.sort_by_key(|v| v.rule);
    out
}

/// `V1`–`V6` of a parsed annual notice, ordered by rule.
pub fn check_notice(n: &ParsedNotice) -> Vec<Violation> {
    let mut out = check_sections(n);
    let count = n.weekdays.len();
    if !(MIN_WEEKDAY_HOLIDAYS..=MAX_WEEKDAY_HOLIDAYS).contains(&count) {
        out.push(Violation::new(
            Rule::V4,
            format!("{count} weekday holidays (expected {MIN_WEEKDAY_HOLIDAYS} to {MAX_WEEKDAY_HOLIDAYS})"),
        ));
    }
    if n.sections.len() < MIN_SECTIONS {
        out.push(Violation::new(
            Rule::V5,
            format!("{} closures (expected at least {MIN_SECTIONS})", n.sections.len()),
        ));
    }
    let new_year = NaiveDate::from_ymd_opt(n.year, 1, 1);
    if !n.sections.iter().any(|s| new_year.is_some_and(|d| s.days.contains(&d))) {
        out.push(Violation::new(Rule::V5, format!("1 January {} is not closed", n.year)));
    }
    out.sort_by_key(|v| v.rule);
    out
}

/// `V1`, `V4`, `V5` and `V6` of a list of holidays of `year`, ordered by rule. Closures are
/// counted as groups of holidays joined across weekends; 1 January must be listed when it is a
/// weekday.
pub fn check_dates(year: i32, dates: &[NaiveDate]) -> Vec<Violation> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut weekdays = BTreeSet::new();
    for d in dates {
        if !in_notice_year(year, *d) {
            out.push(Violation::new(
                Rule::V1,
                format!("{d} is outside {year} and late December of {}", year - 1),
            ));
        }
        if !seen.insert(*d) {
            out.push(Violation::new(Rule::V6, format!("{d} is listed twice")));
        } else if !is_weekday(*d) {
            out.push(Violation::new(Rule::V6, format!("{d} is a weekend day")));
        } else {
            weekdays.insert(*d);
        }
    }
    let count = weekdays.len();
    if !(MIN_WEEKDAY_HOLIDAYS..=MAX_WEEKDAY_HOLIDAYS).contains(&count) {
        out.push(Violation::new(
            Rule::V4,
            format!("{count} weekday holidays (expected {MIN_WEEKDAY_HOLIDAYS} to {MAX_WEEKDAY_HOLIDAYS})"),
        ));
    }
    let groups = holiday_groups(&weekdays);
    if groups < MIN_SECTIONS {
        out.push(Violation::new(
            Rule::V5,
            format!("{groups} groups of holidays (expected at least {MIN_SECTIONS})"),
        ));
    }
    if let Some(new_year) = NaiveDate::from_ymd_opt(year, 1, 1) {
        if is_weekday(new_year) && !weekdays.contains(&new_year) {
            out.push(Violation::new(Rule::V5, format!("1 January {year} is not listed")));
        }
    }
    out.sort_by_key(|v| v.rule);
    out
}

/// The violations as one line (`V2: …; V3: …`), at most [`MAX_REASON_CHARS`] characters.
pub fn summarize(violations: &[Violation]) -> String {
    let text = violations
        .iter()
        .map(Violation::to_string)
        .collect::<Vec<_>>()
        .join("; ");
    if text.chars().count() <= MAX_REASON_CHARS {
        return text;
    }
    let mut cut: String = text.chars().take(MAX_REASON_CHARS - 1).collect();
    cut.push('…');
    cut
}

/// Outcome of the SZSE cross-check (`V7`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrossCheck {
    /// SZSE closes exactly the SSE holidays
    SzseMatch,
    /// The two exchanges differ
    SzseMismatch {
        /// SSE holidays SZSE trades on
        only_sse: Vec<NaiveDate>,
        /// SZSE weekday closures that are not SSE holidays
        only_szse: Vec<NaiveDate>,
    },
    /// SZSE has not published every month of the year
    SzseUnpublished,
    /// SZSE could not be read
    SzseUnavailable,
    /// Not checked
    Skipped,
}

impl CrossCheck {
    /// Stored literal: `szse_match`, `szse_mismatch`, `szse_unpublished`, `szse_unavailable`,
    /// `skipped`.
    pub const fn as_str(&self) -> &'static str {
        match self {
            CrossCheck::SzseMatch => "szse_match",
            CrossCheck::SzseMismatch { .. } => "szse_mismatch",
            CrossCheck::SzseUnpublished => "szse_unpublished",
            CrossCheck::SzseUnavailable => "szse_unavailable",
            CrossCheck::Skipped => "skipped",
        }
    }
}

/// Cross-check the SSE holidays of a year with the SZSE months of that year. Any unpublished
/// month gives [`CrossCheck::SzseUnpublished`]; published months that are not the twelve months
/// of one year give [`CrossCheck::SzseUnavailable`]; SSE holidays outside those months (late
/// December of the year before) are not compared.
pub fn cross_check(sse: &BTreeSet<NaiveDate>, szse: &SzseYear) -> CrossCheck {
    let months = match szse {
        SzseYear::Skipped => {
            return CrossCheck::Skipped;
        }
        SzseYear::Unavailable => {
            return CrossCheck::SzseUnavailable;
        }
        SzseYear::Fetched(months) => months,
    };
    if months.contains(&SzseMonth::Unpublished) {
        return CrossCheck::SzseUnpublished;
    }
    let covered = szse::published_months(months);
    let years: BTreeSet<i32> = covered.iter().map(|(y, _)| *y).collect();
    if covered.len() != 12 || years.len() != 1 {
        return CrossCheck::SzseUnavailable;
    }
    let (only_sse, only_szse) = szse::compare(sse, months);
    if only_sse.is_empty() && only_szse.is_empty() {
        CrossCheck::SzseMatch
    } else {
        CrossCheck::SzseMismatch { only_sse, only_szse }
    }
}

/// Dates a new version adds to and removes from the applied version (stored as JSON
/// `{"added": [...], "removed": [...]}`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diff {
    /// In the new version only
    #[serde(with = "ymd::vec")]
    pub added: Vec<NaiveDate>,
    /// In the applied version only
    #[serde(with = "ymd::vec")]
    pub removed: Vec<NaiveDate>,
}

impl Diff {
    /// Same dates (`V9`).
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }

    /// The new version removes dates (`V8`).
    pub fn shrinks(&self) -> bool {
        !self.removed.is_empty()
    }
}

/// Difference of `new` to `applied` (for a new year `applied` is empty and everything is added).
pub fn diff(new: &BTreeSet<NaiveDate>, applied: &BTreeSet<NaiveDate>) -> Diff {
    Diff {
        added: new.difference(applied).copied().collect(),
        removed: applied.difference(new).copied().collect(),
    }
}

/// When a new year is applied without an administrator.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoApply {
    /// When SZSE agrees
    #[default]
    NewYearCrossChecked,
    /// Never
    Never,
}

impl AutoApply {
    /// Configuration literal: `new_year_cross_checked`, `never`.
    pub const fn as_str(self) -> &'static str {
        match self {
            AutoApply::NewYearCrossChecked => "new_year_cross_checked",
            AutoApply::Never => "never",
        }
    }
}

/// Why a version waits for an administrator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PendingReason {
    /// SZSE could not be read for a new year
    SzseUnavailable,
    /// SZSE differs
    SzseMismatch,
    /// A new year was not cross-checked
    NotCrossChecked,
    /// The version removes dates from an applied year (`V8`)
    Shrinks,
    /// The version adds dates to an applied year
    Changed,
    /// `auto_apply = never`
    AutoApplyOff,
}

impl PendingReason {
    /// Stored literal.
    pub const fn as_str(self) -> &'static str {
        match self {
            PendingReason::SzseUnavailable => "szse_unavailable",
            PendingReason::SzseMismatch => "szse_mismatch",
            PendingReason::NotCrossChecked => "not_cross_checked",
            PendingReason::Shrinks => "removes_dates",
            PendingReason::Changed => "adds_dates",
            PendingReason::AutoApplyOff => "auto_apply_off",
        }
    }
}

impl fmt::Display for PendingReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Input of [`decide`] for one parsed year.
#[derive(Debug, Clone, Copy)]
pub struct DecideInput<'a> {
    /// Source of the year's applied version; `None` for a year without one (a new year)
    pub applied_source: Option<RevisionSource>,
    /// Result of [`check_notice`]
    pub violations: &'a [Violation],
    /// Result of [`cross_check`]
    pub cross_check: &'a CrossCheck,
    /// [`diff`] to the applied version
    pub diff: &'a Diff,
    /// Configured policy
    pub auto_apply: AutoApply,
}

/// What to do with a parsed year (see the module table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Apply the new year
    AutoApply,
    /// Keep the version pending; SZSE has not published the year yet
    WaitSzse,
    /// Keep the version pending for an administrator
    PendingAdmin {
        /// Why
        reason: PendingReason,
    },
    /// Do not use the version
    Rejected {
        /// The violations ([`summarize`])
        reason: String,
    },
    /// Write nothing
    Unchanged,
    /// Record the SSE version in place of the holiday-file or imported one
    SourceUpgrade,
}

/// Decide what to do with a parsed year (see the module table).
pub fn decide(input: &DecideInput<'_>) -> Decision {
    if !input.violations.is_empty() {
        return Decision::Rejected {
            reason: summarize(input.violations),
        };
    }
    let pending = |reason| Decision::PendingAdmin { reason };
    match input.applied_source {
        Some(source) => {
            if input.diff.shrinks() {
                return pending(PendingReason::Shrinks);
            }
            if !input.diff.is_empty() {
                return pending(PendingReason::Changed);
            }
            if source == RevisionSource::Sse {
                return Decision::Unchanged;
            }
            match input.cross_check {
                CrossCheck::SzseMatch => Decision::SourceUpgrade,
                CrossCheck::SzseMismatch { .. } => pending(PendingReason::SzseMismatch),
                CrossCheck::SzseUnpublished | CrossCheck::SzseUnavailable | CrossCheck::Skipped => Decision::Unchanged,
            }
        }
        None => {
            if input.auto_apply == AutoApply::Never {
                return pending(PendingReason::AutoApplyOff);
            }
            match input.cross_check {
                CrossCheck::SzseMatch => Decision::AutoApply,
                CrossCheck::SzseUnpublished => Decision::WaitSzse,
                CrossCheck::SzseUnavailable => pending(PendingReason::SzseUnavailable),
                CrossCheck::SzseMismatch { .. } => pending(PendingReason::SzseMismatch),
                CrossCheck::Skipped => pending(PendingReason::NotCrossChecked),
            }
        }
    }
}

fn in_notice_year(year: i32, d: NaiveDate) -> bool {
    d.year() == year || (d.year() == year - 1 && d.month() == 12 && d.day() >= LATE_DECEMBER_FROM)
}

fn next_weekday(d: NaiveDate) -> NaiveDate {
    let mut x = d + Duration::days(1);
    while !is_weekday(x) {
        x += Duration::days(1);
    }
    x
}

/// The first weekday after `d` that is not in `closed`.
fn first_open_weekday_after(d: NaiveDate, closed: &BTreeSet<NaiveDate>) -> NaiveDate {
    let mut x = next_weekday(d);
    while closed.contains(&x) {
        x = next_weekday(x);
    }
    x
}

/// Number of groups of weekdays, a group continuing while the next weekday is in the set.
fn holiday_groups(weekdays: &BTreeSet<NaiveDate>) -> usize {
    let mut groups = 0;
    let mut prev: Option<NaiveDate> = None;
    for d in weekdays {
        if prev.is_none_or(|p| next_weekday(p) != *d) {
            groups += 1;
        }
        prev = Some(*d);
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market::trading_calendar::sse::parse_notice;

    const NOTICE_2026: &str = include_str!("fixtures/sse_notice_2026.html");
    const NOTICE_2025: &str = include_str!("fixtures/sse_notice_2025.html");
    const NOTICE_2027: &str = include_str!("fixtures/sse_notice_2027_fictional.txt");

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn rules(v: &[Violation]) -> Vec<Rule> {
        v.iter().map(|v| v.rule).collect()
    }

    fn check(year: i32, text: &str) -> Vec<Rule> {
        rules(&check_notice(&parse_notice(year, text).unwrap()))
    }

    /// `M月D日（星期X）`.
    fn cn(date: NaiveDate) -> String {
        let names = ["一", "二", "三", "四", "五", "六", "日"];
        format!(
            "{}月{}日（星期{}）",
            date.month(),
            date.day(),
            names[date.weekday().num_days_from_monday() as usize]
        )
    }

    /// A notice closing the given ranges, each reopening on the right day.
    fn notice(ranges: &[(NaiveDate, NaiveDate)]) -> String {
        let closed: BTreeSet<NaiveDate> = ranges
            .iter()
            .flat_map(|(a, b)| a.iter_days().take_while(move |x| x <= b))
            .filter(|x| is_weekday(*x))
            .collect();
        ranges
            .iter()
            .map(|(a, b)| {
                let reopen = cn(first_open_weekday_after(*b, &closed));
                if a == b {
                    format!("{}休市，{reopen}起照常开市。", cn(*a))
                } else {
                    format!("{}至{}休市，{reopen}起照常开市。", cn(*a), cn(*b))
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The twelve SZSE months of `year` closing weekends and `closed`.
    fn szse_year(year: i32, closed: &BTreeSet<NaiveDate>) -> Vec<SzseMonth> {
        (1..=12)
            .map(|m| {
                let days = d(year, m, 1)
                    .iter_days()
                    .take_while(|x| x.month() == m)
                    .map(|x| (x, is_weekday(x) && !closed.contains(&x)))
                    .collect();
                SzseMonth::Published(days)
            })
            .collect()
    }

    fn holidays_2026() -> BTreeSet<NaiveDate> {
        parse_notice(2026, NOTICE_2026).unwrap().weekdays
    }

    #[test]
    fn published_notices_pass() {
        assert_eq!(check(2026, NOTICE_2026), vec![]);
        assert_eq!(check(2025, NOTICE_2025), vec![]);
        assert_eq!(check(2027, NOTICE_2027), vec![]);
    }

    #[test]
    fn wrong_stated_weekday() {
        let text = NOTICE_2026.replace("1月1日（星期四）", "1月1日（星期五）");
        assert_eq!(check(2026, &text), vec![Rule::V2]);
    }

    #[test]
    fn wrong_or_missing_reopening_day() {
        let text = NOTICE_2026.replace("1月5日（星期一）起照常开市", "1月6日（星期二）起照常开市");
        assert_eq!(check(2026, &text), vec![Rule::V3]);
        let text = NOTICE_2026.replace("，4月7日（星期二）起照常开市", "");
        assert_eq!(check(2026, &text), vec![Rule::V3]);
    }

    #[test]
    fn too_few_closures_or_no_new_year() {
        let text = NOTICE_2025.replace(
            "（五）端午节：5月31日（星期六）至6月2日（星期一）休市，6月3日（星期二）起照常开市。",
            "",
        );
        assert_eq!(check(2025, &text), vec![Rule::V5]);
        let text = NOTICE_2026.replace(
            "1月1日（星期四）至1月3日（星期六）",
            "1月2日（星期五）至1月3日（星期六）",
        );
        assert_eq!(check(2026, &text), vec![Rule::V5]);
    }

    #[test]
    fn weekday_given_as_weekend_or_closed_twice() {
        let text = NOTICE_2026.replace(
            "另外，5月9日（星期六）为周末休市",
            "另外，5月9日（星期六）、5月11日（星期一）为周末休市",
        );
        assert_eq!(check(2026, &text), vec![Rule::V6]);
        let text = format!("{NOTICE_2026}\n<p>10月7日（星期三）休市，10月8日（星期四）起照常开市。</p>");
        assert_eq!(check(2026, &text), vec![Rule::V6]);
    }

    #[test]
    fn holiday_count_bounds() {
        let nine = notice(&[
            (d(2026, 1, 1), d(2026, 1, 1)),
            (d(2026, 2, 16), d(2026, 2, 17)),
            (d(2026, 4, 6), d(2026, 4, 6)),
            (d(2026, 5, 1), d(2026, 5, 1)),
            (d(2026, 6, 19), d(2026, 6, 19)),
            (d(2026, 9, 25), d(2026, 9, 25)),
            (d(2026, 10, 1), d(2026, 10, 2)),
        ]);
        assert_eq!(parse_notice(2026, &nine).unwrap().weekdays.len(), 9);
        assert_eq!(check(2026, &nine), vec![Rule::V4]);
        let twenty_six = notice(&[
            (d(2026, 1, 1), d(2026, 1, 2)),
            (d(2026, 2, 16), d(2026, 2, 27)),
            (d(2026, 4, 6), d(2026, 4, 6)),
            (d(2026, 5, 1), d(2026, 5, 7)),
            (d(2026, 6, 19), d(2026, 6, 19)),
            (d(2026, 10, 1), d(2026, 10, 9)),
        ]);
        assert_eq!(parse_notice(2026, &twenty_six).unwrap().weekdays.len(), 26);
        assert_eq!(check(2026, &twenty_six), vec![Rule::V4]);
        let twenty_five = twenty_six
            .replace("10月9日（星期五）", "10月8日（星期四）")
            .replace("10月12日（星期一）起", "10月9日（星期五）起");
        assert_eq!(check(2026, &twenty_five), vec![]);
    }

    #[test]
    fn dates_outside_the_year() {
        let across = "元旦：12月31日（星期三）至1月2日（星期五）休市，1月5日（星期一）起照常开市。";
        assert_eq!(rules(&check_sections(&parse_notice(2026, across).unwrap())), vec![]);
        let early = "2025年12月20日（星期六）至1月2日（星期五）休市，1月5日（星期一）起照常开市。";
        assert_eq!(
            rules(&check_sections(&parse_notice(2026, early).unwrap())),
            vec![Rule::V1]
        );
        let elsewhere = "2025年3月3日（星期一）休市，2025年3月4日（星期二）起照常开市。";
        assert_eq!(
            rules(&check_sections(&parse_notice(2026, elsewhere).unwrap())),
            vec![Rule::V1]
        );
    }

    #[test]
    fn date_lists() {
        let file: Vec<NaiveDate> = holidays_2026().into_iter().collect();
        assert_eq!(check_dates(2026, &file), vec![]);
        let mut saturday = file.clone();
        saturday.push(d(2026, 6, 20));
        assert_eq!(rules(&check_dates(2026, &saturday)), vec![Rule::V6]);
        let mut twice = file.clone();
        twice.push(d(2026, 6, 19));
        assert_eq!(rules(&check_dates(2026, &twice)), vec![Rule::V6]);
        let mut other_year = file.clone();
        other_year.push(d(2025, 6, 2));
        assert_eq!(rules(&check_dates(2026, &other_year)), vec![Rule::V1]);
        let mut late_december = file.clone();
        late_december.push(d(2025, 12, 31));
        assert_eq!(rules(&check_dates(2026, &late_december)), vec![]);
        let no_new_year: Vec<NaiveDate> = file.iter().copied().filter(|x| *x != d(2026, 1, 1)).collect();
        assert_eq!(rules(&check_dates(2026, &no_new_year)), vec![Rule::V5]);
        let few: Vec<NaiveDate> = file.iter().copied().filter(|x| x.month() <= 5).collect();
        assert_eq!(rules(&check_dates(2026, &few)), vec![Rule::V5]);
        assert_eq!(rules(&check_dates(2026, &file[..9])), vec![Rule::V4, Rule::V5]);
        // 2028-01-01 is a Saturday: a list without it does not break the new-year rule.
        assert!(check_dates(2028, &[d(2028, 1, 3)])
            .iter()
            .all(|v| !v.detail.contains("1 January")));
    }

    #[test]
    fn groups_join_across_weekends() {
        let set: BTreeSet<NaiveDate> = [d(2026, 2, 20), d(2026, 2, 23), d(2026, 2, 25)].into_iter().collect();
        assert_eq!(holiday_groups(&set), 2);
        assert_eq!(holiday_groups(&holidays_2026()), 7);
    }

    #[test]
    fn cross_check_outcomes() {
        let sse = holidays_2026();
        let agree = SzseYear::Fetched(szse_year(2026, &sse));
        assert_eq!(cross_check(&sse, &agree), CrossCheck::SzseMatch);

        let mut more = sse.clone();
        more.insert(d(2026, 7, 21));
        assert_eq!(
            cross_check(&sse, &SzseYear::Fetched(szse_year(2026, &more))),
            CrossCheck::SzseMismatch {
                only_sse: vec![],
                only_szse: vec![d(2026, 7, 21)]
            }
        );
        let mut fewer = sse.clone();
        fewer.remove(&d(2026, 10, 7));
        assert_eq!(
            cross_check(&sse, &SzseYear::Fetched(szse_year(2026, &fewer))),
            CrossCheck::SzseMismatch {
                only_sse: vec![d(2026, 10, 7)],
                only_szse: vec![]
            }
        );

        let mut unpublished = szse_year(2026, &sse);
        unpublished[11] = SzseMonth::Unpublished;
        assert_eq!(
            cross_check(&sse, &SzseYear::Fetched(unpublished)),
            CrossCheck::SzseUnpublished
        );
        let mut eleven = szse_year(2026, &sse);
        eleven.pop();
        assert_eq!(
            cross_check(&sse, &SzseYear::Fetched(eleven)),
            CrossCheck::SzseUnavailable
        );
        assert_eq!(cross_check(&sse, &SzseYear::Unavailable), CrossCheck::SzseUnavailable);
        assert_eq!(cross_check(&sse, &SzseYear::Skipped), CrossCheck::Skipped);

        // A holiday in late December of the year before is outside the compared months.
        let mut across = sse.clone();
        across.insert(d(2025, 12, 31));
        assert_eq!(cross_check(&across, &agree), CrossCheck::SzseMatch);

        let literals: Vec<&str> = [
            CrossCheck::SzseMatch,
            CrossCheck::SzseMismatch {
                only_sse: vec![],
                only_szse: vec![],
            },
            CrossCheck::SzseUnpublished,
            CrossCheck::SzseUnavailable,
            CrossCheck::Skipped,
        ]
        .iter()
        .map(CrossCheck::as_str)
        .collect();
        assert_eq!(
            literals,
            [
                "szse_match",
                "szse_mismatch",
                "szse_unpublished",
                "szse_unavailable",
                "skipped"
            ]
        );
    }

    #[test]
    fn diff_and_its_json() {
        let applied: BTreeSet<NaiveDate> = [d(2027, 1, 1), d(2027, 2, 8)].into_iter().collect();
        let new: BTreeSet<NaiveDate> = [d(2027, 1, 1), d(2027, 2, 9)].into_iter().collect();
        let x = diff(&new, &applied);
        assert_eq!(
            x,
            Diff {
                added: vec![d(2027, 2, 9)],
                removed: vec![d(2027, 2, 8)]
            }
        );
        assert!(x.shrinks());
        assert!(!x.is_empty());
        assert!(diff(&applied, &applied).is_empty());
        let json = serde_json::to_string(&x).unwrap();
        assert_eq!(json, r#"{"added":["2027-02-09"],"removed":["2027-02-08"]}"#);
        assert_eq!(serde_json::from_str::<Diff>(&json).unwrap(), x);
    }

    fn decision(
        applied_source: Option<RevisionSource>,
        violations: &[Violation],
        cross_check: CrossCheck,
        diff: Diff,
        auto_apply: AutoApply,
    ) -> Decision {
        decide(&DecideInput {
            applied_source,
            violations,
            cross_check: &cross_check,
            diff: &diff,
            auto_apply,
        })
    }

    #[test]
    fn decide_new_year_rows() {
        let all_new = Diff {
            added: vec![d(2027, 1, 1)],
            removed: vec![],
        };
        let on = AutoApply::NewYearCrossChecked;
        let mismatch = CrossCheck::SzseMismatch {
            only_sse: vec![d(2027, 1, 1)],
            only_szse: vec![],
        };
        assert_eq!(
            decision(None, &[], CrossCheck::SzseMatch, all_new.clone(), on),
            Decision::AutoApply
        );
        assert_eq!(
            decision(None, &[], CrossCheck::SzseUnpublished, all_new.clone(), on),
            Decision::WaitSzse
        );
        assert_eq!(
            decision(None, &[], CrossCheck::SzseUnavailable, all_new.clone(), on),
            Decision::PendingAdmin {
                reason: PendingReason::SzseUnavailable
            }
        );
        assert_eq!(
            decision(None, &[], mismatch, all_new.clone(), on),
            Decision::PendingAdmin {
                reason: PendingReason::SzseMismatch
            }
        );
        assert_eq!(
            decision(None, &[], CrossCheck::Skipped, all_new.clone(), on),
            Decision::PendingAdmin {
                reason: PendingReason::NotCrossChecked
            }
        );
        assert_eq!(
            decision(None, &[], CrossCheck::SzseMatch, all_new, AutoApply::Never),
            Decision::PendingAdmin {
                reason: PendingReason::AutoApplyOff
            }
        );
    }

    #[test]
    fn decide_rejects_any_notice_violation() {
        let violations = [Violation::new(Rule::V2, "2027-01-01 is stated as Thu but is a Fri")];
        let got = decision(
            None,
            &violations,
            CrossCheck::SzseMatch,
            Diff::default(),
            AutoApply::NewYearCrossChecked,
        );
        assert_eq!(
            got,
            Decision::Rejected {
                reason: "V2: 2027-01-01 is stated as Thu but is a Fri".into()
            }
        );
        let got = decision(
            Some(RevisionSource::Sse),
            &violations,
            CrossCheck::SzseMatch,
            Diff::default(),
            AutoApply::Never,
        );
        assert!(matches!(got, Decision::Rejected { .. }));
    }

    #[test]
    fn decide_applied_year_rows() {
        let on = AutoApply::NewYearCrossChecked;
        let sse = Some(RevisionSource::Sse);
        let file = Some(RevisionSource::File);
        let added = Diff {
            added: vec![d(2026, 7, 21)],
            removed: vec![],
        };
        let removed = Diff {
            added: vec![],
            removed: vec![d(2026, 10, 7)],
        };
        let mismatch = CrossCheck::SzseMismatch {
            only_sse: vec![],
            only_szse: vec![d(2026, 7, 21)],
        };
        assert_eq!(
            decision(sse, &[], CrossCheck::SzseMatch, added.clone(), on),
            Decision::PendingAdmin {
                reason: PendingReason::Changed
            }
        );
        assert_eq!(
            decision(sse, &[], CrossCheck::SzseMatch, removed.clone(), on),
            Decision::PendingAdmin {
                reason: PendingReason::Shrinks
            }
        );
        assert_eq!(
            decision(file, &[], CrossCheck::SzseMatch, removed, on),
            Decision::PendingAdmin {
                reason: PendingReason::Shrinks
            }
        );
        assert_eq!(
            decision(sse, &[], CrossCheck::SzseMatch, Diff::default(), on),
            Decision::Unchanged
        );
        assert_eq!(
            decision(sse, &[], mismatch.clone(), Diff::default(), on),
            Decision::Unchanged
        );
        // The holiday file (or an import) with the same dates.
        assert_eq!(
            decision(file, &[], CrossCheck::SzseMatch, Diff::default(), on),
            Decision::SourceUpgrade
        );
        assert_eq!(
            decision(
                Some(RevisionSource::Import),
                &[],
                CrossCheck::SzseMatch,
                Diff::default(),
                AutoApply::Never
            ),
            Decision::SourceUpgrade
        );
        assert_eq!(
            decision(file, &[], mismatch, Diff::default(), on),
            Decision::PendingAdmin {
                reason: PendingReason::SzseMismatch
            }
        );
        for cc in [
            CrossCheck::SzseUnpublished,
            CrossCheck::SzseUnavailable,
            CrossCheck::Skipped,
        ] {
            assert_eq!(decision(file, &[], cc, Diff::default(), on), Decision::Unchanged);
        }
        assert_eq!(
            decision(file, &[], CrossCheck::SzseMatch, added, on),
            Decision::PendingAdmin {
                reason: PendingReason::Changed
            }
        );
    }

    #[test]
    fn decide_on_parsed_fixtures() {
        let n = parse_notice(2027, NOTICE_2027).unwrap();
        let violations = check_notice(&n);
        let cc = cross_check(&n.weekdays, &SzseYear::Fetched(szse_year(2027, &n.weekdays)));
        let x = diff(&n.weekdays, &BTreeSet::new());
        assert_eq!(x.added.len(), 17);
        let input = DecideInput {
            applied_source: None,
            violations: &violations,
            cross_check: &cc,
            diff: &x,
            auto_apply: AutoApply::default(),
        };
        assert_eq!(decide(&input), Decision::AutoApply);

        let n = parse_notice(2026, NOTICE_2026).unwrap();
        let violations = check_notice(&n);
        let cc = cross_check(&n.weekdays, &SzseYear::Fetched(szse_year(2026, &n.weekdays)));
        let x = diff(&n.weekdays, &holidays_2026());
        let input = DecideInput {
            applied_source: Some(RevisionSource::File),
            violations: &violations,
            cross_check: &cc,
            diff: &x,
            auto_apply: AutoApply::default(),
        };
        assert_eq!(decide(&input), Decision::SourceUpgrade);
    }

    #[test]
    fn summary_is_bounded() {
        let many: Vec<Violation> = (0..40)
            .map(|i| Violation::new(Rule::V2, format!("date {i} is wrong")))
            .collect();
        let s = summarize(&many);
        assert_eq!(s.chars().count(), MAX_REASON_CHARS);
        assert!(s.ends_with('…'));
        assert!(s.starts_with("V2: date 0 is wrong; V2: date 1"));
        assert_eq!(summarize(&[]), "");
    }

    #[test]
    fn literals() {
        assert_eq!(
            serde_json::to_string(&AutoApply::NewYearCrossChecked).unwrap(),
            "\"new_year_cross_checked\""
        );
        assert_eq!(
            serde_json::from_str::<AutoApply>("\"never\"").unwrap(),
            AutoApply::Never
        );
        assert_eq!(AutoApply::default().as_str(), "new_year_cross_checked");
        assert_eq!(Rule::V7.code(), "V7");
        assert_eq!(PendingReason::Shrinks.to_string(), "removes_dates");
    }
}
