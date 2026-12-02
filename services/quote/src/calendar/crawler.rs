//! One run of the trading calendar's crawler, and the task that schedules the runs.
//!
//! # A run ([`CalendarService::run_now`])
//!
//! 1. Read the SSE holiday list page. A page without any holiday notice ends the run
//!    (`layout_changed`). Further pages (at most `max_list_pages`, at
//!    `{list directory}/{name}_{n}.{ext}` from the page's `createPageHTML` call) are read only
//!    when a year that needs its annual notice is older than the first page reaches
//!    ([`needs_older_pages`]); such a page that cannot be read is skipped.
//! 2. Pick the notices ([`notice_targets`]): the annual notice of each year from last year to
//!    next year, unless the year's applied version came from that very page; and the
//!    single-holiday notices of years with an applied version that were listed on or after the
//!    day that version was decided, each once per process.
//! 3. Parse the notices. The years whose decision depends on SZSE ([`needs_szse`]) get its twelve
//!    months (the reading of a year stops at its first unpublished month); this month and next
//!    month are read as well when their year has an applied version.
//! 4. Decide every year ([`plan_run`], pure) and record the versions through
//!    [`CalendarService::commit_with`], against the state at that moment.
//! 5. Compare SZSE's remaining days of this month and next month with the effective calendar
//!    ([`szse_differences`]): a difference is an alert (`calendar.mismatch`), never a change.
//! 6. Keep the run (`last_run`), the retry and what the alerts need.
//!
//! # Decisions ([`plan_run`])
//!
//! | Year | Result |
//! |---|---|
//! | The annual notice breaks V1–V6 | A `rejected` version (once per notice and content) |
//! | Applied from SSE, the same dates | Nothing (V9) |
//! | Applied from the holiday file, the notice adds dates and removes none | Decided as a year without an applied version ([`decide_year`]): applied once SZSE agrees, since the holiday file only bridged the year |
//! | Otherwise | [`decide`]: applied, source upgrade, waiting for SZSE, or pending for an administrator |
//!
//! An applied version (by the crawler or an administrator, [`apply_rows`]) supersedes the
//! year's previous applied version and its other pending versions. A pending version with the
//! same dates is decided again by every run instead of being written again: it is applied once
//! the decision allows, and replaced by a new pending version (the old one superseded) when the
//! reason changes, except back to waiting for SZSE. A version an administrator or a check
//! rejected is not proposed again from the same page with the same dates.
//!
//! A single-holiday notice ([`holiday_difference`]) is compared with the applied version from
//! its first closed day to its reopening day; when they differ, a pending version of the
//! applied dates with that holiday as the notice states it waits for an administrator.
//!
//! # Outcome of a run
//!
//! `failed` (a request failed: network, HTTP status, timeout; the run is retried), else
//! `layout_changed` (a page could not be used), else `parse_failed` (a notice broke the checks),
//! else `ok` (rows were recorded), else `unchanged`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::convert::Infallible;
use std::sync::Arc;

use chrono::{Datelike, NaiveDate};
use chrono_tz::Tz;
use kunlun_common::market::trading_calendar::sse::{
    parse_list, parse_notice, parse_paging, ListEntry, ListKind, ListPaging, ParsedNotice,
};
use kunlun_common::market::trading_calendar::szse::{parse_month, SzseMonth, SzseYear};
use kunlun_common::market::trading_calendar::validate::{
    check_notice, check_sections, cross_check, decide, diff, summarize, AutoApply, CrossCheck, DecideInput, Decision,
    Diff, PendingReason, Violation,
};
use kunlun_common::market::trading_calendar::{is_weekday, CalendarSnapshot, RevisionSource, CALENDAR_MARKET};
use kunlun_common::market::{Market, TradingCalendar};
use kunlun_common::quote::admin::{RetryInfo, RunInfo};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use super::alerts::{Problem, RunFindings};
use super::fetch::{fetch_row, Answer, FetchKind, Fetcher, OUTCOME_OK, OUTCOME_PARSE_FAILED, OUTCOME_UNCHANGED};
use super::schedule::{
    backoff, defer_out_of_session, local_time, next_slot, random_jitter, startup_due, utc_us, Trigger, MAX_RETRIES,
};
use super::state::{CalendarState, RevisionStatus, DECIDED_BY_AUTO, REASON_WAITING_SZSE};
use super::{CalendarService, CommitError};
use crate::config::SZSE_MONTH_PLACEHOLDER;
use crate::store::rows::{clip_chars, day_number, CalendarRevisionRow};

/// `reason` of a version the crawler applied because SZSE agrees.
pub const REASON_CROSS_CHECKED: &str = "cross_checked";
/// `reason` of an SSE version that replaced a holiday-file or imported one with the same dates.
pub const REASON_SOURCE_UPGRADE: &str = "source_upgrade";
/// Run outcome `ok`.
pub const RUN_OK: &str = "ok";
/// Run outcome `unchanged`.
pub const RUN_UNCHANGED: &str = "unchanged";
/// Run outcome `failed`.
pub const RUN_FAILED: &str = "failed";
/// Run outcome `layout_changed`.
pub const RUN_LAYOUT_CHANGED: &str = "layout_changed";
/// Run outcome `parse_failed`.
pub const RUN_PARSE_FAILED: &str = "parse_failed";
/// Longest description kept (characters).
pub const MAX_DETAIL_CHARS: usize = 512;

/// A notice a run reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// The year it covers
    pub year: i32,
    /// Its absolute URL
    pub url: String,
    /// Its title
    pub title: String,
    /// The listed date
    pub date: Option<NaiveDate>,
    /// An annual notice; otherwise a single-holiday notice
    pub annual: bool,
}

/// A parsed notice.
#[derive(Debug, Clone)]
pub struct NoticeInput {
    /// The year it covers
    pub year: i32,
    /// Its absolute URL
    pub url: String,
    /// Its title
    pub title: String,
    /// The listed date
    pub date: Option<NaiveDate>,
    /// `sha256:<hex>` of the page
    pub content_sha256: String,
    /// The parse
    pub parsed: ParsedNotice,
}

/// What a run read.
#[derive(Debug, Clone, Default)]
pub struct RunInput {
    /// Annual notices
    pub annual: Vec<NoticeInput>,
    /// Single-holiday notices
    pub holiday: Vec<NoticeInput>,
    /// SZSE's months of the years that need the cross-check
    pub szse: BTreeMap<i32, SzseYear>,
}

/// What a run did with a year.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YearAction {
    /// A version was applied
    Applied,
    /// An SSE version replaced a holiday-file or imported one with the same dates
    SourceUpgrade,
    /// A version waits for SZSE
    Waiting,
    /// A version waits for an administrator
    Pending,
    /// A version was rejected
    Rejected,
    /// Nothing to record
    Unchanged,
    /// Not decided in this run
    Skipped,
}

impl YearAction {
    /// Literal for the logs and the run's description.
    pub const fn as_str(self) -> &'static str {
        match self {
            YearAction::Applied => "applied",
            YearAction::SourceUpgrade => "source_upgrade",
            YearAction::Waiting => "waiting_szse",
            YearAction::Pending => "pending",
            YearAction::Rejected => "rejected",
            YearAction::Unchanged => "unchanged",
            YearAction::Skipped => "skipped",
        }
    }
}

/// The decision of one notice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YearOutcome {
    /// The year
    pub year: i32,
    /// The notice
    pub url: String,
    /// What was done
    pub action: YearAction,
    /// The version concerned
    pub revision: Option<u32>,
    /// Description
    pub detail: String,
    /// A notice that could not be used (`calendar.layout.changed`)
    pub problem: Option<String>,
}

/// The rows of a run and what they mean.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    /// Rows to record
    pub revisions: Vec<CalendarRevisionRow>,
    /// One per notice
    pub outcomes: Vec<YearOutcome>,
}

/// Why [`CalendarService::run_now`] did not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunRefused {
    /// `[calendar] crawl = false`
    CrawlDisabled,
    /// Another run is in progress
    Busy,
    /// The calendar's rows are not loaded
    NotLoaded,
}

/// The crawler's state between runs.
#[derive(Debug, Default)]
pub struct CrawlState {
    /// The last run
    pub(crate) last_run: Option<RunInfo>,
    /// The retry after a failed run
    pub(crate) retry: Option<RetryInfo>,
    /// When the startup run is due (if it still is)
    pub(crate) startup_at: Option<i64>,
    /// Scheduled runs come after this time
    pub(crate) sched_from_us: i64,
    /// What the alerts need
    pub(crate) findings: RunFindings,
    /// Single-holiday notices compared already
    pub(crate) checked: HashSet<String>,
    /// Body hash of the last answer of each URL
    seen: HashMap<String, String>,
    seeded: bool,
    /// Alerts logged: event → (local day, level)
    pub(crate) logged: HashMap<String, (NaiveDate, String)>,
}

impl CrawlState {
    /// Scheduled runs after `now_us`.
    pub fn new(now_us: i64) -> Self {
        Self {
            sched_from_us: now_us,
            ..Self::default()
        }
    }
}

fn list<T: ToString>(items: &[T]) -> String {
    items.iter().map(ToString::to_string).collect::<Vec<_>>().join(",")
}

fn same_dates(rows: &[NaiveDate], set: &BTreeSet<NaiveDate>) -> bool {
    rows.len() == set.len() && rows.iter().all(|d| set.contains(d))
}

/// `href` of a list entry made absolute against `base` (the SSE site).
pub fn absolute_url(base: &str, href: &str) -> String {
    let href = href.trim();
    if href.starts_with("http://") || href.starts_with("https://") {
        return href.to_string();
    }
    if let Some(rest) = href.strip_prefix("//") {
        let scheme = base.split_once("://").map_or("https", |(s, _)| s);
        return format!("{scheme}://{rest}");
    }
    let base = base.trim_end_matches('/');
    if href.starts_with('/') {
        format!("{base}{href}")
    } else {
        format!("{base}/{href}")
    }
}

/// URL of list page `n` (from 2): `{name}_{n}.{ext}` in the directory of `list_url`.
pub fn page_url(list_url: &str, paging: &ListPaging, n: u32) -> String {
    let dir = list_url.rfind('/').map_or(list_url, |i| &list_url[..=i]);
    format!("{dir}{}_{n}.{}", paging.name, paging.ext)
}

/// Whether a year from last year to next year lacks an applied version and an annual notice in
/// `entries` while being older than `entries` reach (its notice would be published in December
/// of the year before, earlier than the oldest entry).
pub fn needs_older_pages(state: &CalendarState, entries: &[ListEntry], today: NaiveDate) -> bool {
    let Some(oldest) = entries.iter().filter_map(|e| e.date).min() else {
        return false;
    };
    let y = today.year();
    (y - 1..=y + 1).any(|year| {
        let listed = entries.iter().any(|e| e.kind == ListKind::AnnualNotice { year });
        let older = NaiveDate::from_ymd_opt(year - 1, 12, 1).is_some_and(|published| oldest > published);
        state.applied(year).is_none() && !listed && older
    })
}

/// The notices to read (see the module documentation, step 2); `checked` holds the
/// single-holiday notices compared already.
pub fn notice_targets(
    state: &CalendarState,
    entries: &[ListEntry],
    today: NaiveDate,
    base_url: &str,
    checked: &HashSet<String>,
    tz: &Tz,
) -> Vec<Target> {
    let y = today.year();
    let years = y - 1..=y + 1;
    let mut out = Vec::new();
    let mut annual = BTreeSet::new();
    for e in entries {
        match &e.kind {
            ListKind::AnnualNotice { year } if years.contains(year) => {
                if !annual.insert(*year) {
                    continue;
                }
                let url = absolute_url(base_url, &e.href);
                let read = state
                    .applied(*year)
                    .is_some_and(|a| a.source == RevisionSource::Sse.as_str() && a.source_url == url);
                if !read {
                    out.push(Target {
                        year: *year,
                        url,
                        title: e.title.clone(),
                        date: e.date,
                        annual: true,
                    });
                }
            }
            ListKind::HolidayNotice { year, .. } if years.contains(year) => {
                let Some(applied) = state.applied(*year) else {
                    continue;
                };
                let url = absolute_url(base_url, &e.href);
                let decided = local_time(tz, applied.decided_us).date();
                if e.date.is_some_and(|d| d >= decided) && !checked.contains(&url) {
                    out.push(Target {
                        year: *year,
                        url,
                        title: e.title.clone(),
                        date: e.date,
                        annual: false,
                    });
                }
            }
            _ => {}
        }
    }
    out
}

/// Whether a version of the notice's year was rejected from the same page with the same
/// content or dates.
fn rejected_before(state: &CalendarState, n: &NoticeInput) -> bool {
    state.versions_of(n.year).into_iter().any(|(r, st)| {
        st == RevisionStatus::Rejected
            && r.source == RevisionSource::Sse.as_str()
            && r.source_url == n.url
            && (r.content_sha256 == n.content_sha256 || same_dates(&r.holidays, &n.parsed.weekdays))
    })
}

/// Whether the decision of an annual notice depends on SZSE: it passes V1–V6, was not rejected
/// before, and its year's applied version is not an SSE version with the same dates.
pub fn needs_szse(state: &CalendarState, n: &NoticeInput) -> bool {
    if !check_notice(&n.parsed).is_empty() || rejected_before(state, n) {
        return false;
    }
    !state
        .applied(n.year)
        .is_some_and(|a| a.source == RevisionSource::Sse.as_str() && same_dates(&a.holidays, &n.parsed.weekdays))
}

/// [`decide`] for a notice of a year whose applied version is `applied`: a holiday-file
/// version that the notice only adds dates to is decided as a year without an applied version.
pub fn decide_year(
    applied: Option<&CalendarRevisionRow>,
    violations: &[Violation],
    cc: &CrossCheck,
    d: &Diff,
    auto_apply: AutoApply,
) -> Decision {
    let source = applied.map(|a| RevisionSource::parse(&a.source).unwrap_or(RevisionSource::Import));
    let file_grows = source == Some(RevisionSource::File) && !d.is_empty() && !d.shrinks();
    let applied_source = if file_grows { None } else { source };
    decide(&DecideInput {
        applied_source,
        violations,
        cross_check: cc,
        diff: d,
        auto_apply,
    })
}

/// The source of `applied` when it differs from `new_source` (`replaced_source`).
pub fn replaced_source(applied: Option<&CalendarRevisionRow>, new_source: &str) -> String {
    applied
        .filter(|a| a.source != new_source)
        .map(|a| a.source.clone())
        .unwrap_or_default()
}

/// `row` superseded at `now_us`.
pub fn superseded(row: &CalendarRevisionRow, reason: &str, decided_by: &str, now_us: i64) -> CalendarRevisionRow {
    CalendarRevisionRow {
        status: RevisionStatus::Superseded.as_str().into(),
        reason: reason.into(),
        decided_by: decided_by.into(),
        calendar_version: 0,
        decided_us: now_us,
        ..row.clone()
    }
}

/// The rows that apply `target` (an `applied` row): the year's applied version and its other
/// pending versions superseded, then `target`.
pub fn apply_rows(
    state: &CalendarState,
    target: CalendarRevisionRow,
    decided_by: &str,
    now_us: i64,
) -> Vec<CalendarRevisionRow> {
    let (year, revision) = (target.year, target.revision);
    let reason = format!("replaced by revision {revision}");
    let mut out: Vec<CalendarRevisionRow> = state
        .applied(year)
        .into_iter()
        .chain(state.pending().into_iter().filter(|p| p.year == year))
        .filter(|r| r.revision != revision)
        .map(|r| superseded(r, &reason, decided_by, now_us))
        .collect();
    out.push(target);
    out
}

/// What a single-holiday notice says differently from `applied`, from the first closed day of
/// each closure to its reopening day (both included): weekdays it closes that `applied` keeps
/// open, and holidays of `applied` it keeps open.
pub fn holiday_difference(n: &ParsedNotice, applied: &BTreeSet<NaiveDate>) -> (Vec<NaiveDate>, Vec<NaiveDate>) {
    let mut added = BTreeSet::new();
    let mut removed = BTreeSet::new();
    for s in &n.sections {
        let Some(first) = s.days.first().copied() else {
            continue;
        };
        let end = s.reopen.unwrap_or_else(|| s.last_day());
        let closed: BTreeSet<NaiveDate> = s.days.iter().copied().collect();
        for d in first.iter_days().take_while(|d| *d <= end) {
            if !is_weekday(d) {
                continue;
            }
            match (closed.contains(&d), applied.contains(&d)) {
                (true, false) => {
                    added.insert(d);
                }
                (false, true) => {
                    removed.insert(d);
                }
                _ => {}
            }
        }
    }
    (added.into_iter().collect(), removed.into_iter().collect())
}

/// This month and next month of `today`.
pub fn coming_months(today: NaiveDate) -> [(i32, u32); 2] {
    let next = if today.month() == 12 {
        (today.year() + 1, 1)
    } else {
        (today.year(), today.month() + 1)
    };
    [(today.year(), today.month()), next]
}

/// SZSE's weekdays from `today` on, in years the snapshot covers, that differ from it:
/// `(SZSE closes, the calendar keeps open)` and `(SZSE trades, the calendar closes)`.
pub fn szse_differences(
    snapshot: &CalendarSnapshot,
    months: &[SzseMonth],
    today: NaiveDate,
) -> (Vec<NaiveDate>, Vec<NaiveDate>) {
    let closed: BTreeSet<NaiveDate> = snapshot.holidays.iter().chain(&snapshot.provisional).copied().collect();
    let mut closes = Vec::new();
    let mut trades = Vec::new();
    for m in months {
        let SzseMonth::Published(days) = m else {
            continue;
        };
        for (d, trading) in days {
            if *d < today || !is_weekday(*d) || !snapshot.covers(d.year()) {
                continue;
            }
            match (*trading, closed.contains(d)) {
                (false, false) => closes.push(*d),
                (true, true) => trades.push(*d),
                _ => {}
            }
        }
    }
    (closes, trades)
}

fn cross_check_detail(cc: &CrossCheck) -> String {
    match cc {
        CrossCheck::SzseMismatch { only_sse, only_szse } => format!(
            "szse_mismatch (SSE only [{}], SZSE only [{}])",
            list(only_sse),
            list(only_szse)
        ),
        other => other.as_str().to_string(),
    }
}

struct Planner<'a> {
    state: &'a CalendarState,
    auto_apply: AutoApply,
    now_us: i64,
    next: BTreeMap<i32, u32>,
    plan: Plan,
}

impl Planner<'_> {
    fn revision(&mut self, year: i32) -> u32 {
        let state = self.state;
        let n = self.next.entry(year).or_insert_with(|| state.next_revision(year));
        let r = *n;
        *n = n.saturating_add(1);
        r
    }

    fn outcome(
        &mut self,
        n: &NoticeInput,
        action: YearAction,
        revision: Option<u32>,
        detail: String,
        problem: Option<String>,
    ) {
        self.plan.outcomes.push(YearOutcome {
            year: n.year,
            url: n.url.clone(),
            action,
            revision,
            detail,
            problem,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn notice_row(
        &self,
        n: &NoticeInput,
        revision: u32,
        status: RevisionStatus,
        holidays: Vec<NaiveDate>,
        cc: &CrossCheck,
        d: Diff,
        reason: &str,
        decided_by: &str,
        replaced: String,
    ) -> CalendarRevisionRow {
        CalendarRevisionRow {
            market: CALENDAR_MARKET.into(),
            year: n.year,
            revision,
            status: status.as_str().into(),
            source: RevisionSource::Sse.as_str().into(),
            source_url: n.url.clone(),
            notice_title: n.title.clone(),
            notice_date: n.date.map_or(0, day_number),
            content_sha256: n.content_sha256.clone(),
            holidays,
            weekend_closures: n.parsed.weekend_closures.iter().copied().collect(),
            cross_check: cc.as_str().into(),
            diff: d,
            replaced_source: replaced,
            reason: reason.into(),
            decided_by: decided_by.into(),
            calendar_version: 0,
            created_us: self.now_us,
            decided_us: self.now_us,
        }
    }

    fn annual(&mut self, n: &NoticeInput, szse: Option<&SzseYear>) {
        let state = self.state;
        let year = n.year;
        let new = &n.parsed.weekdays;
        let dates: Vec<NaiveDate> = new.iter().copied().collect();
        let violations = check_notice(&n.parsed);
        let applied = state.applied(year);
        let applied_dates: BTreeSet<NaiveDate> = applied
            .map(|a| a.holidays.iter().copied().collect())
            .unwrap_or_default();
        let d = diff(new, &applied_dates);
        if !violations.is_empty() {
            let reason = summarize(&violations);
            let problem = Some(format!(
                "the {year} annual notice {} breaks the checks: {reason}",
                n.url
            ));
            if rejected_before(state, n) {
                self.outcome(n, YearAction::Unchanged, None, "rejected before".into(), problem);
            } else {
                let revision = self.revision(year);
                let row = self.notice_row(
                    n,
                    revision,
                    RevisionStatus::Rejected,
                    dates,
                    &CrossCheck::Skipped,
                    d,
                    &reason,
                    DECIDED_BY_AUTO,
                    String::new(),
                );
                self.plan.revisions.push(row);
                self.outcome(n, YearAction::Rejected, Some(revision), reason, problem);
            }
            return;
        }
        if rejected_before(state, n) {
            self.outcome(
                n,
                YearAction::Unchanged,
                None,
                "rejected before (the same page and dates)".into(),
                None,
            );
            return;
        }
        if applied.is_some_and(|a| a.source == RevisionSource::Sse.as_str()) && d.is_empty() {
            self.outcome(
                n,
                YearAction::Unchanged,
                applied.map(|a| a.revision),
                "the applied version has the same dates".into(),
                None,
            );
            return;
        }
        let Some(szse) = szse else {
            self.outcome(n, YearAction::Skipped, None, "SZSE was not read".into(), None);
            return;
        };
        let cc = cross_check(new, szse);
        let checked = cross_check_detail(&cc);
        let decision = decide_year(applied, &violations, &cc, &d, self.auto_apply);
        let same = state
            .pending()
            .into_iter()
            .find(|r| r.year == year && r.source == RevisionSource::Sse.as_str() && same_dates(&r.holidays, new));
        match &decision {
            Decision::AutoApply | Decision::SourceUpgrade => {
                let (action, reason) = if decision == Decision::SourceUpgrade {
                    (YearAction::SourceUpgrade, REASON_SOURCE_UPGRADE)
                } else {
                    (YearAction::Applied, REASON_CROSS_CHECKED)
                };
                let replaced = replaced_source(applied, RevisionSource::Sse.as_str());
                let target = match same {
                    Some(r) => CalendarRevisionRow {
                        status: RevisionStatus::Applied.as_str().into(),
                        cross_check: cc.as_str().into(),
                        diff: d,
                        replaced_source: replaced,
                        reason: reason.into(),
                        decided_by: DECIDED_BY_AUTO.into(),
                        calendar_version: 0,
                        decided_us: self.now_us,
                        ..r.clone()
                    },
                    None => {
                        let revision = self.revision(year);
                        self.notice_row(
                            n,
                            revision,
                            RevisionStatus::Applied,
                            dates,
                            &cc,
                            d,
                            reason,
                            DECIDED_BY_AUTO,
                            replaced,
                        )
                    }
                };
                let revision = target.revision;
                self.plan
                    .revisions
                    .extend(apply_rows(state, target, DECIDED_BY_AUTO, self.now_us));
                self.outcome(n, action, Some(revision), checked, None);
            }
            Decision::WaitSzse | Decision::PendingAdmin { .. } => {
                let (action, reason) = match &decision {
                    Decision::PendingAdmin { reason } => (YearAction::Pending, reason.as_str()),
                    _ => (YearAction::Waiting, REASON_WAITING_SZSE),
                };
                if let Some(r) = same {
                    if r.reason == reason || reason == REASON_WAITING_SZSE {
                        let kept = if r.reason == REASON_WAITING_SZSE {
                            YearAction::Waiting
                        } else {
                            YearAction::Pending
                        };
                        self.outcome(
                            n,
                            kept,
                            Some(r.revision),
                            format!("still {} ({checked})", r.reason),
                            None,
                        );
                        return;
                    }
                }
                let revision = self.revision(year);
                let replaced_by = format!("replaced by revision {revision}");
                for p in state.pending().into_iter().filter(|p| p.year == year) {
                    self.plan
                        .revisions
                        .push(superseded(p, &replaced_by, DECIDED_BY_AUTO, self.now_us));
                }
                let row = self.notice_row(
                    n,
                    revision,
                    RevisionStatus::Pending,
                    dates,
                    &cc,
                    d,
                    reason,
                    "",
                    String::new(),
                );
                self.plan.revisions.push(row);
                self.outcome(n, action, Some(revision), format!("{reason} ({checked})"), None);
            }
            Decision::Unchanged => {
                self.outcome(
                    n,
                    YearAction::Unchanged,
                    applied.map(|a| a.revision),
                    format!("the applied version has the same dates ({checked})"),
                    None,
                );
            }
            Decision::Rejected { reason } => {
                self.outcome(n, YearAction::Unchanged, None, reason.clone(), None);
            }
        }
    }

    fn holiday(&mut self, n: &NoticeInput) {
        let state = self.state;
        let year = n.year;
        let Some(applied) = state.applied(year) else {
            self.outcome(
                n,
                YearAction::Skipped,
                None,
                "the year has no applied version".into(),
                None,
            );
            return;
        };
        let violations = check_sections(&n.parsed);
        if !violations.is_empty() {
            let problem = format!(
                "the {year} single-holiday notice {} breaks the checks: {}",
                n.url,
                summarize(&violations)
            );
            self.outcome(
                n,
                YearAction::Unchanged,
                None,
                "breaks the checks".into(),
                Some(problem),
            );
            return;
        }
        let applied_dates: BTreeSet<NaiveDate> = applied.holidays.iter().copied().collect();
        let (added, removed) = holiday_difference(&n.parsed, &applied_dates);
        if added.is_empty() && removed.is_empty() {
            self.outcome(
                n,
                YearAction::Unchanged,
                Some(applied.revision),
                "agrees with the applied version".into(),
                None,
            );
            return;
        }
        let mut dates = applied_dates.clone();
        dates.extend(added.iter().copied());
        for r in &removed {
            dates.remove(r);
        }
        let detail = format!(
            "closes [{}] and keeps open [{}] against revision {}",
            list(&added),
            list(&removed),
            applied.revision
        );
        let proposed = state.versions_of(year).into_iter().any(|(r, st)| {
            matches!(st, RevisionStatus::Pending | RevisionStatus::Rejected) && same_dates(&r.holidays, &dates)
        });
        if proposed {
            self.outcome(
                n,
                YearAction::Unchanged,
                None,
                format!("{detail}; proposed before"),
                None,
            );
            return;
        }
        let d = diff(&dates, &applied_dates);
        let reason = if d.shrinks() {
            PendingReason::Shrinks
        } else {
            PendingReason::Changed
        };
        let revision = self.revision(year);
        let row = self.notice_row(
            n,
            revision,
            RevisionStatus::Pending,
            dates.into_iter().collect(),
            &CrossCheck::Skipped,
            d,
            reason.as_str(),
            "",
            String::new(),
        );
        self.plan.revisions.push(row);
        self.outcome(
            n,
            YearAction::Pending,
            Some(revision),
            format!("{} ({detail})", reason.as_str()),
            None,
        );
    }
}

/// Decide every notice of `input` against `state` at `now_us` (see the module documentation).
pub fn plan_run(state: &CalendarState, input: &RunInput, auto_apply: AutoApply, now_us: i64) -> Plan {
    let mut p = Planner {
        state,
        auto_apply,
        now_us,
        next: BTreeMap::new(),
        plan: Plan::default(),
    };
    for n in &input.annual {
        p.annual(n, input.szse.get(&n.year));
    }
    for n in &input.holiday {
        if p.plan.revisions.iter().any(|r| r.year == n.year) {
            p.outcome(
                n,
                YearAction::Skipped,
                None,
                "the year changed in this run".into(),
                None,
            );
            continue;
        }
        p.holiday(n);
    }
    p.plan
}

/// What one run found.
#[derive(Debug, Default)]
struct Report {
    requests: u32,
    failures: Vec<String>,
    layout: Vec<String>,
    parse: Vec<String>,
    mismatch: Vec<String>,
    notes: Vec<String>,
    written: usize,
}

impl Report {
    fn outcome(&self) -> &'static str {
        if !self.failures.is_empty() {
            RUN_FAILED
        } else if !self.layout.is_empty() {
            RUN_LAYOUT_CHANGED
        } else if !self.parse.is_empty() {
            RUN_PARSE_FAILED
        } else if self.written > 0 {
            RUN_OK
        } else {
            RUN_UNCHANGED
        }
    }

    fn detail(&self) -> String {
        let all: Vec<&String> = self
            .failures
            .iter()
            .chain(&self.layout)
            .chain(&self.parse)
            .chain(&self.mismatch)
            .chain(&self.notes)
            .collect();
        clip_chars(
            &all.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("; "),
            MAX_DETAIL_CHARS,
        )
    }
}

/// Keep `found` in `slot` (from `since_us`, or since it was first found); with nothing found a
/// complete run clears it and an incomplete one keeps it.
fn keep_problem(slot: &mut Option<Problem>, found: &[String], complete: bool, since_us: i64) {
    if found.is_empty() {
        if complete {
            *slot = None;
        }
        return;
    }
    let since_us = slot.as_ref().map_or(since_us, |p| p.since_us);
    *slot = Some(Problem {
        since_us,
        detail: clip_chars(&found.join("; "), MAX_DETAIL_CHARS),
    });
}

fn log_outcome(o: &YearOutcome) {
    let revision = o.revision.map_or_else(|| "-".to_string(), |v| v.to_string());
    let detail = o.detail.replace('"', "'");
    match o.action {
        YearAction::Applied | YearAction::SourceUpgrade | YearAction::Waiting | YearAction::Pending => {
            info!(
                "quote.calendar: year.{} year={} revision={revision} url=\"{}\" detail=\"{detail}\"",
                o.action.as_str(),
                o.year,
                o.url
            );
        }
        YearAction::Rejected => {
            warn!(
                "quote.calendar: year.rejected year={} revision={revision} url=\"{}\" detail=\"{detail}\"",
                o.year, o.url
            );
        }
        YearAction::Unchanged | YearAction::Skipped => {
            debug!(
                "quote.calendar: year.{} year={} revision={revision} url=\"{}\" detail=\"{detail}\"",
                o.action.as_str(),
                o.year,
                o.url
            );
        }
    }
}

impl CalendarService {
    /// Run the crawler once now (see the module documentation). A manual run is refused while
    /// another runs or while the rows are not loaded; a scheduled one waits for its turn.
    pub async fn run_now(&self, trigger: Trigger) -> Result<RunInfo, RunRefused> {
        let Some(fetcher) = self.fetcher.as_ref() else {
            return Err(RunRefused::CrawlDisabled);
        };
        let _turn = if trigger == Trigger::Manual {
            if !self.loaded() {
                return Err(RunRefused::NotLoaded);
            }
            self.running.try_lock().map_err(|_| RunRefused::Busy)?
        } else {
            self.running.lock().await
        };
        Ok(self.run_locked(fetcher, trigger).await)
    }

    async fn run_locked(&self, fetcher: &Fetcher, trigger: Trigger) -> RunInfo {
        let started_us = self.clock.now_us();
        debug!("quote.calendar: run.start trigger={}", trigger.as_str());
        let mut r = Report::default();
        if self.loaded() {
            self.crawl(fetcher, &mut r).await;
        } else {
            r.failures.push("the calendar's rows are not loaded".into());
        }
        let run = RunInfo {
            trigger: trigger.as_str().into(),
            started_us,
            finished_us: self.clock.now_us(),
            outcome: r.outcome().into(),
            requests: r.requests,
            detail: r.detail(),
        };
        self.finish_run(trigger, &run, &r);
        run
    }

    /// Keep the run, schedule the retry of a failed one, and keep what the alerts need.
    fn finish_run(&self, trigger: Trigger, run: &RunInfo, r: &Report) {
        let failed = run.outcome == RUN_FAILED;
        let problems: Vec<String> = r.layout.iter().chain(&r.parse).cloned().collect();
        let mut c = self.crawl_lock();
        c.last_run = Some(run.clone());
        keep_problem(&mut c.findings.layout, &problems, !failed, run.started_us);
        keep_problem(&mut c.findings.mismatch, &r.mismatch, !failed, run.started_us);
        if failed {
            if c.findings.failures == 0 {
                c.findings.failing_since_us = run.started_us;
            }
            c.findings.failures += 1;
            c.findings.last_error = clip_chars(&r.failures.join("; "), MAX_DETAIL_CHARS);
            let attempt = if trigger == Trigger::Retry {
                c.retry.map_or(1, |x| x.attempt + 1)
            } else {
                1
            };
            let wait = i64::try_from(backoff(attempt, random_jitter()).as_micros()).unwrap_or(i64::MAX);
            c.retry = (attempt <= MAX_RETRIES).then(|| RetryInfo {
                attempt,
                next_us: self.defer_us(run.finished_us.saturating_add(wait)),
            });
        } else {
            c.findings.failures = 0;
            c.findings.last_error.clear();
            c.retry = None;
        }
        let retry = c
            .retry
            .map_or_else(|| "-".to_string(), |x| format!("{}@{}", x.attempt, x.next_us));
        drop(c);
        let detail = run.detail.replace('"', "'");
        let e_ms = (run.finished_us - run.started_us) / 1_000;
        if failed || run.outcome == RUN_LAYOUT_CHANGED || run.outcome == RUN_PARSE_FAILED {
            warn!(
                "quote.calendar: run.done trigger={} outcome={} requests={} e.ms={e_ms} retry={retry} detail=\"{detail}\"",
                run.trigger,
                run.outcome,
                run.requests
            );
        } else {
            info!(
                "quote.calendar: run.done trigger={} outcome={} requests={} e.ms={e_ms} detail=\"{detail}\"",
                run.trigger, run.outcome, run.requests
            );
        }
        self.wake.notify_one();
        self.log_alerts();
    }

    /// Record one answer as a fetch row; `None` chooses `ok` or `unchanged` by the previous
    /// answer of the URL.
    fn note(&self, kind: FetchKind, a: &Answer, outcome: Option<&str>, detail: &str) {
        let outcome = match outcome {
            Some(o) => o,
            None => {
                let mut c = self.crawl_lock();
                let same = c.seen.get(&a.url) == Some(&a.content_sha256);
                c.seen.insert(a.url.clone(), a.content_sha256.clone());
                if same {
                    OUTCOME_UNCHANGED
                } else {
                    OUTCOME_OK
                }
            }
        };
        debug!(
            "quote.calendar: fetch kind={} url=\"{}\" status={} bytes={} outcome={outcome}",
            kind.as_str(),
            a.url,
            a.http_status,
            a.bytes
        );
        self.metrics
            .calendar_fetch
            .inc(&[("kind", kind.as_str()), ("outcome", outcome)]);
        self.record_fetch(fetch_row(kind, a, outcome, detail));
    }

    /// `GET url`; a failed request is recorded and counted as the run's failure.
    async fn request(&self, f: &Fetcher, kind: FetchKind, url: &str, r: &mut Report) -> Option<Answer> {
        r.requests += 1;
        let a = f.get(url).await;
        match &a.body {
            Ok(_) => Some(a),
            Err(e) => {
                let detail = format!("{} {url}: {}", kind.as_str(), e.detail());
                self.note(kind, &a, Some(e.outcome()), &detail);
                r.failures.push(detail);
                None
            }
        }
    }

    /// SZSE's month; `None` when it could not be read or used.
    async fn szse_month(&self, f: &Fetcher, year: i32, month: u32, r: &mut Report) -> Option<SzseMonth> {
        let url = self
            .cfg
            .szse_month_url
            .replace(SZSE_MONTH_PLACEHOLDER, &format!("{year:04}-{month:02}"));
        let a = self.request(f, FetchKind::SzseMonth, &url, r).await?;
        match parse_month(year, month, a.text()) {
            Ok(m) => {
                self.note(FetchKind::SzseMonth, &a, None, "");
                Some(m)
            }
            Err(e) => {
                let detail = format!("SZSE {year}-{month:02} {url}: {e}");
                self.note(FetchKind::SzseMonth, &a, Some(OUTCOME_PARSE_FAILED), &detail);
                r.layout.push(detail);
                None
            }
        }
    }

    /// Read further list pages while a needed year is older than the entries reach; a page that
    /// cannot be read ends the paging without failing the run.
    #[allow(clippy::too_many_arguments)]
    async fn older_pages(
        &self,
        f: &Fetcher,
        list_url: &str,
        first: &str,
        state: &CalendarState,
        today: NaiveDate,
        entries: &mut Vec<ListEntry>,
        r: &mut Report,
    ) {
        let Some(paging) = parse_paging(first) else {
            r.notes.push("the list page has no paging".into());
            return;
        };
        let last = paging.pages.min(1 + self.cfg.max_list_pages);
        for n in 2..=last {
            let url = page_url(list_url, &paging, n);
            r.requests += 1;
            let a = f.get(&url).await;
            let page = match &a.body {
                Ok(text) => text.clone(),
                Err(e) => {
                    let detail = format!("SSE list page {n} {url}: {}", e.detail());
                    self.note(FetchKind::SseList, &a, Some(e.outcome()), &detail);
                    r.notes.push(detail);
                    return;
                }
            };
            match parse_list(&page) {
                Ok(more) => {
                    self.note(FetchKind::SseList, &a, None, "");
                    for e in more {
                        if !entries.iter().any(|x| x.href == e.href) {
                            entries.push(e);
                        }
                    }
                }
                Err(e) => {
                    let detail = format!("SSE list page {n} {url}: {e}");
                    self.note(FetchKind::SseList, &a, Some(OUTCOME_PARSE_FAILED), &detail);
                    r.notes.push(detail);
                    return;
                }
            }
            if !needs_older_pages(state, entries, today) {
                return;
            }
        }
    }

    /// The body of a run (see the module documentation).
    async fn crawl(&self, f: &Fetcher, r: &mut Report) {
        let today = self.today();
        let state = self.lock().state.clone();
        {
            let mut c = self.crawl_lock();
            if !c.seeded {
                c.seeded = true;
                for x in state
                    .fetches()
                    .filter(|x| x.outcome == OUTCOME_OK || x.outcome == OUTCOME_UNCHANGED)
                {
                    c.seen.insert(x.url.clone(), x.content_sha256.clone());
                }
            }
        }

        // 1. The list.
        let list_url = self.cfg.sse_list_url.clone();
        let Some(page) = self.request(f, FetchKind::SseList, &list_url, r).await else {
            return;
        };
        let mut entries = match parse_list(page.text()) {
            Ok(e) => {
                self.note(FetchKind::SseList, &page, None, "");
                e
            }
            Err(e) => {
                let detail = format!("SSE list {list_url}: {e}");
                self.note(FetchKind::SseList, &page, Some(OUTCOME_PARSE_FAILED), &detail);
                r.layout.push(detail);
                return;
            }
        };
        if self.cfg.max_list_pages > 0 && needs_older_pages(&state, &entries, today) {
            self.older_pages(f, &list_url, page.text(), &state, today, &mut entries, r)
                .await;
        }

        // 2. and 3. The notices.
        let checked = self.crawl_lock().checked.clone();
        let mut input = RunInput::default();
        for t in notice_targets(&state, &entries, today, &self.cfg.sse_base_url, &checked, &self.tz) {
            let Some(a) = self.request(f, FetchKind::SseNotice, &t.url, r).await else {
                continue;
            };
            match parse_notice(t.year, a.text()) {
                Ok(parsed) => {
                    self.note(FetchKind::SseNotice, &a, None, "");
                    let n = NoticeInput {
                        year: t.year,
                        url: t.url,
                        title: t.title,
                        date: t.date,
                        content_sha256: a.content_sha256.clone(),
                        parsed,
                    };
                    if t.annual {
                        input.annual.push(n);
                    } else {
                        input.holiday.push(n);
                    }
                }
                Err(e) => {
                    let what = if t.annual { "annual" } else { "single-holiday" };
                    let detail = format!("the {} {what} notice {}: {e}", t.year, t.url);
                    self.note(FetchKind::SseNotice, &a, Some(OUTCOME_PARSE_FAILED), &detail);
                    r.layout.push(detail);
                }
            }
        }

        // SZSE: the years to cross-check, then this month and next month.
        let years: BTreeSet<i32> = input
            .annual
            .iter()
            .filter(|n| needs_szse(&state, n))
            .map(|n| n.year)
            .collect();
        let mut months: BTreeMap<(i32, u32), SzseMonth> = BTreeMap::new();
        for &year in &years {
            let mut read = Vec::new();
            let mut complete = true;
            for month in 1..=12 {
                let Some(m) = self.szse_month(f, year, month, r).await else {
                    complete = false;
                    break;
                };
                let unpublished = m == SzseMonth::Unpublished;
                months.insert((year, month), m.clone());
                read.push(m);
                if unpublished {
                    break;
                }
            }
            input.szse.insert(
                year,
                if complete {
                    SzseYear::Fetched(read)
                } else {
                    SzseYear::Unavailable
                },
            );
        }
        let mut coming = Vec::new();
        for (year, month) in coming_months(today) {
            if let Some(m) = months.get(&(year, month)) {
                coming.push(m.clone());
            } else if !years.contains(&year) && state.applied(year).is_some() {
                coming.extend(self.szse_month(f, year, month, r).await);
            }
        }

        // 4. Decide and record.
        let auto_apply = self.cfg.auto_apply;
        let decided = self.commit_with("crawl", |state, _today, now_us| {
            let plan = plan_run(state, &input, auto_apply, now_us);
            let written = plan.revisions.len();
            Ok::<_, Infallible>((plan.revisions, Vec::new(), (plan.outcomes, written)))
        });
        match decided {
            Ok((_, (outcomes, written))) => {
                r.written += written;
                let mut compared = Vec::new();
                for o in outcomes {
                    log_outcome(&o);
                    if let Some(p) = &o.problem {
                        r.parse.push(p.clone());
                    } else if input.holiday.iter().any(|n| n.url == o.url) {
                        compared.push(o.url.clone());
                    }
                    if o.action != YearAction::Unchanged && o.action != YearAction::Skipped {
                        let revision = o.revision.map(|v| format!(" revision {v}")).unwrap_or_default();
                        r.notes.push(format!("{} {}{revision}", o.year, o.action.as_str()));
                    }
                }
                self.crawl_lock().checked.extend(compared);
            }
            Err(CommitError::NotLoaded(e)) => r.failures.push(e),
            Err(CommitError::Refused(never)) => match never {},
        }

        // 5. SZSE's coming days against the calendar.
        let (closes, trades) = szse_differences(&self.snapshot(), &coming, today);
        if !closes.is_empty() || !trades.is_empty() {
            r.mismatch.push(format!(
                "SZSE closes [{}] that the calendar keeps open and trades on [{}] that the calendar closes",
                list(&closes),
                list(&trades)
            ));
        }
    }

    /// Whether `day` is an A-share trading day by the served calendar.
    fn is_trading_day(&self, day: NaiveDate) -> bool {
        is_weekday(day) && self.calendar.is_trading_day(Market::CnA, day)
    }

    /// `us` moved out of the trading session ([`defer_out_of_session`]).
    pub(crate) fn defer_us(&self, us: i64) -> i64 {
        let local = local_time(&self.tz, us);
        let moved = defer_out_of_session(local, &|d| self.is_trading_day(d));
        if moved == local {
            us
        } else {
            utc_us(&self.tz, moved)
        }
    }

    /// The next run of the schedule task and its trigger.
    pub(crate) fn due_of(&self, state: &CalendarState, c: &CrawlState, now_us: i64) -> (i64, Trigger) {
        let applied = |y: i32| state.applied(y).is_some();
        let (slot, trigger) = next_slot(local_time(&self.tz, c.sched_from_us), &self.cfg, &applied);
        let mut due = (utc_us(&self.tz, slot), trigger);
        if let Some(r) = c.retry {
            if r.next_us < due.0 {
                due = (r.next_us, Trigger::Retry);
            }
        }
        if let Some(at) = c.startup_at {
            if at < due.0 && startup_due(local_time(&self.tz, now_us).date(), &applied) {
                due = (at, Trigger::Startup);
            }
        }
        due
    }

    fn next_due(&self, now_us: i64) -> (i64, Trigger) {
        let inner = self.lock();
        let c = self.crawl_lock();
        self.due_of(&inner.state, &c, now_us)
    }

    /// Take the due run `trigger` (at `at_us`); `false` when a startup run is no longer due.
    fn take_due(&self, trigger: Trigger, at_us: i64) -> bool {
        let now = self.clock.now_us();
        let inner = self.lock();
        let mut c = self.crawl_lock();
        match trigger {
            Trigger::Startup => {
                c.startup_at = None;
                startup_due(local_time(&self.tz, now).date(), &|y| inner.state.applied(y).is_some())
            }
            Trigger::Monthly | Trigger::DecemberDaily => {
                c.sched_from_us = at_us;
                true
            }
            Trigger::Retry | Trigger::Manual => true,
        }
    }

    /// Start the schedule task (see [`super::schedule`]); `None` with `[calendar] crawl = false`.
    /// The startup run is planned `startup_delay_s` from now, moved out of the trading session.
    pub fn spawn_crawler(self: Arc<Self>) -> Option<JoinHandle<()>> {
        self.fetcher.as_ref()?;
        let now = self.clock.now_us();
        let delay = i64::try_from(self.cfg.startup_delay_s.saturating_mul(1_000_000)).unwrap_or(i64::MAX);
        let first = self.defer_us(now.saturating_add(delay));
        {
            let mut c = self.crawl_lock();
            c.startup_at = Some(first);
            c.sched_from_us = now;
        }
        info!(
            "quote.calendar: crawler.started startup_at_us={first} run_day={} run_at={} december_daily_from={}",
            self.cfg.run_day,
            self.cfg.run_at.format("%H:%M"),
            self.cfg.december_daily_from
        );
        Some(tokio::spawn(async move {
            loop {
                let now = self.clock.now_us();
                let (at, trigger) = self.next_due(now);
                if at > now {
                    tokio::select! {
                        () = self.clock.sleep_until(at) => {}
                        () = self.wake.notified() => {}
                    }
                    continue;
                }
                if !self.take_due(trigger, at) {
                    continue;
                }
                if let Err(e) = self.run_now(trigger).await {
                    debug!("quote.calendar: run.refused trigger={} reason={e:?}", trigger.as_str());
                }
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::market::trading_calendar::sha256_of;

    const NOTICE_2026: &str =
        include_str!("../../../../common/src/market/trading_calendar/fixtures/sse_notice_2026.html");
    const NOTICE_2027: &str =
        include_str!("../../../../common/src/market/trading_calendar/fixtures/sse_notice_2027_fictional.txt");
    const LIST: &str = include_str!("../../../../common/src/market/trading_calendar/fixtures/sse_list_20261106.html");
    const BASE: &str = "https://example.invalid";

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn tz() -> Tz {
        "Asia/Shanghai".parse().unwrap()
    }

    fn notice(year: i32, text: &str, url: &str) -> NoticeInput {
        NoticeInput {
            year,
            url: url.into(),
            title: format!("关于上海证券交易所{year}年部分节假日休市安排的通知"),
            date: Some(d(year - 1, 12, 22)),
            content_sha256: kunlun_common::market::trading_calendar::content_sha256(text.as_bytes()),
            parsed: parse_notice(year, text).unwrap(),
        }
    }

    /// The twelve SZSE months of `year` closing weekends and `closed`.
    fn szse(year: i32, closed: &BTreeSet<NaiveDate>) -> SzseYear {
        SzseYear::Fetched(
            (1..=12)
                .map(|m| {
                    let days = d(year, m, 1)
                        .iter_days()
                        .take_while(|x| x.month() == m)
                        .map(|x| (x, is_weekday(x) && !closed.contains(&x)))
                        .collect();
                    SzseMonth::Published(days)
                })
                .collect(),
        )
    }

    fn file_row(year: i32, dates: &[NaiveDate], at: i64) -> CalendarRevisionRow {
        CalendarRevisionRow {
            market: "cna".into(),
            year,
            revision: 1,
            status: "applied".into(),
            source: "file".into(),
            source_url: String::new(),
            notice_title: String::new(),
            notice_date: 0,
            content_sha256: sha256_of(dates, &[]),
            holidays: dates.to_vec(),
            weekend_closures: vec![],
            cross_check: "skipped".into(),
            diff: Diff::default(),
            replaced_source: String::new(),
            reason: "bootstrap".into(),
            decided_by: "auto".into(),
            calendar_version: 1,
            created_us: at,
            decided_us: at,
        }
    }

    fn statuses(plan: &Plan) -> Vec<(i32, u32, String)> {
        plan.revisions
            .iter()
            .map(|r| (r.year, r.revision, r.status.clone()))
            .collect()
    }

    #[test]
    fn urls_of_list_entries_and_pages() {
        assert_eq!(
            absolute_url(BASE, "/disclosure/c/x.shtml"),
            "https://example.invalid/disclosure/c/x.shtml"
        );
        assert_eq!(
            absolute_url("http://127.0.0.1:9/", "c/x.shtml"),
            "http://127.0.0.1:9/c/x.shtml"
        );
        assert_eq!(
            absolute_url(BASE, "//cdn.example.invalid/x"),
            "https://cdn.example.invalid/x"
        );
        assert_eq!(absolute_url(BASE, "https://other/x"), "https://other/x");
        let paging = parse_paging(LIST).unwrap();
        assert_eq!(
            page_url(
                "https://example.invalid/disclosure/dealinstruc/closed/list/",
                &paging,
                2
            ),
            "https://example.invalid/disclosure/dealinstruc/closed/list/s_list_2.shtml"
        );
        assert_eq!(
            page_url("http://h/list/s_list.shtml", &paging, 3),
            "http://h/list/s_list_3.shtml"
        );
    }

    #[test]
    fn the_notices_a_run_reads() {
        let entries = parse_list(LIST).unwrap();
        let today = d(2026, 11, 9);
        let mut state = CalendarState::default();
        // Nothing applied: the annual notices of 2025 and 2026 (2027 is not listed), no
        // single-holiday notice.
        let urls: Vec<(i32, bool)> = notice_targets(&state, &entries, today, BASE, &HashSet::new(), &tz())
            .into_iter()
            .map(|t| (t.year, t.annual))
            .collect();
        assert_eq!(urls, [(2026, true), (2025, true)]);
        assert!(
            !needs_older_pages(&state, &entries, today),
            "the first page reaches back to 2024"
        );
        // 2026 applied from its notice page: not read again; the single-holiday notices of 2026
        // listed on or after the day it was decided are.
        let mut applied = file_row(2026, &[d(2026, 1, 1)], noon_us(2026, 6, 1));
        applied.source = "sse".into();
        applied.source_url = format!("{BASE}/disclosure/announcement/general/c/c_20251222_10802507.shtml");
        state.insert_revision(applied);
        let targets = notice_targets(&state, &entries, today, BASE, &HashSet::new(), &tz());
        let got: Vec<(i32, bool, String)> = targets
            .iter()
            .map(|t| (t.year, t.annual, t.url.rsplit('/').next().unwrap().to_string()))
            .collect();
        assert_eq!(
            got,
            [
                (2026, false, "c_20260915_10832273.shtml".to_string()),
                (2026, false, "c_20260611_10821419.shtml".to_string()),
                (2025, true, "c_20241223_10767108.shtml".to_string())
            ]
        );
        let checked: HashSet<String> = targets.iter().filter(|t| !t.annual).map(|t| t.url.clone()).collect();
        assert_eq!(
            notice_targets(&state, &entries, today, BASE, &checked, &tz()).len(),
            1,
            "compared once"
        );
        // A first page that does not reach a missing year's notice.
        let recent: Vec<ListEntry> = entries
            .iter()
            .filter(|e| e.date.is_some_and(|x| x >= d(2025, 6, 1)))
            .cloned()
            .collect();
        assert!(
            needs_older_pages(&CalendarState::default(), &recent, today),
            "2025's notice is older than the entries"
        );
        let mut covered = CalendarState::default();
        covered.insert_revision(file_row(2025, &[d(2025, 1, 1)], 1));
        assert!(
            !needs_older_pages(&covered, &recent, today),
            "2025 applied; 2026 listed; 2027 not published yet"
        );
    }

    fn noon_us(y: i32, m: u32, day: u32) -> i64 {
        utc_us(&tz(), d(y, m, day).and_hms_opt(12, 0, 0).unwrap())
    }

    #[test]
    fn a_new_year_waits_for_szse_then_applies() {
        let n = notice(2027, NOTICE_2027, "https://sse/c_2027.shtml");
        let state = CalendarState::default();
        assert!(needs_szse(&state, &n));
        let unpublished = SzseYear::Fetched(vec![SzseMonth::Unpublished]);
        let input = RunInput {
            annual: vec![n.clone()],
            szse: BTreeMap::from([(2027, unpublished)]),
            ..RunInput::default()
        };
        let plan = plan_run(&state, &input, AutoApply::NewYearCrossChecked, 10);
        assert_eq!(statuses(&plan), [(2027, 1, "pending".to_string())]);
        assert_eq!(plan.revisions[0].reason, REASON_WAITING_SZSE);
        assert_eq!(
            (
                plan.revisions[0].notice_date,
                plan.revisions[0].holidays.len(),
                plan.revisions[0].source.as_str()
            ),
            (20261222, 17, "sse")
        );
        let mut state = state;
        for r in plan.revisions {
            state.insert_revision(r);
        }
        // Still unpublished: nothing is written again.
        assert!(plan_run(&state, &input, AutoApply::NewYearCrossChecked, 20)
            .revisions
            .is_empty());
        // Published and the same: the pending version is applied.
        let agree = RunInput {
            annual: vec![n.clone()],
            szse: BTreeMap::from([(2027, szse(2027, &n.parsed.weekdays))]),
            ..RunInput::default()
        };
        let plan = plan_run(&state, &agree, AutoApply::NewYearCrossChecked, 30);
        assert_eq!(statuses(&plan), [(2027, 1, "applied".to_string())]);
        assert_eq!(
            (
                plan.revisions[0].reason.as_str(),
                plan.revisions[0].cross_check.as_str(),
                plan.revisions[0].created_us,
                plan.revisions[0].decided_us
            ),
            (REASON_CROSS_CHECKED, "szse_match", 10, 30)
        );
        assert_eq!(plan.outcomes[0].action, YearAction::Applied);
    }

    #[test]
    fn a_waiting_version_becomes_a_mismatch_and_never_waits_again() {
        let n = notice(2027, NOTICE_2027, "https://sse/c_2027.shtml");
        let mut state = CalendarState::default();
        let wait = RunInput {
            annual: vec![n.clone()],
            szse: BTreeMap::from([(2027, SzseYear::Fetched(vec![SzseMonth::Unpublished]))]),
            ..RunInput::default()
        };
        for r in plan_run(&state, &wait, AutoApply::NewYearCrossChecked, 10).revisions {
            state.insert_revision(r);
        }
        let mut other = n.parsed.weekdays.clone();
        other.insert(d(2027, 7, 21));
        let differ = RunInput {
            annual: vec![n.clone()],
            szse: BTreeMap::from([(2027, szse(2027, &other))]),
            ..RunInput::default()
        };
        let plan = plan_run(&state, &differ, AutoApply::NewYearCrossChecked, 20);
        assert_eq!(
            statuses(&plan),
            [(2027, 1, "superseded".to_string()), (2027, 2, "pending".to_string())]
        );
        assert_eq!(plan.revisions[1].reason, "szse_mismatch");
        assert!(
            plan.outcomes[0].detail.contains("SZSE only [2027-07-21]"),
            "{}",
            plan.outcomes[0].detail
        );
        for r in plan.revisions {
            state.insert_revision(r);
        }
        // Unpublished again (or still different): the pending version stays as it is.
        assert!(plan_run(&state, &wait, AutoApply::NewYearCrossChecked, 30)
            .revisions
            .is_empty());
        assert!(plan_run(&state, &differ, AutoApply::NewYearCrossChecked, 30)
            .revisions
            .is_empty());
    }

    #[test]
    fn the_holiday_file_bridge_is_replaced_when_the_notice_only_adds_dates() {
        let n = notice(2027, NOTICE_2027, "https://sse/c_2027.shtml");
        let agree = BTreeMap::from([(2027, szse(2027, &n.parsed.weekdays))]);
        // The holiday file held 1 January 2027 alone: the notice is applied once SZSE agrees.
        let mut state = CalendarState::default();
        state.insert_revision(file_row(2027, &[d(2027, 1, 1)], 5));
        let input = RunInput {
            annual: vec![n.clone()],
            szse: agree.clone(),
            ..RunInput::default()
        };
        let plan = plan_run(&state, &input, AutoApply::NewYearCrossChecked, 10);
        assert_eq!(
            statuses(&plan),
            [(2027, 1, "superseded".to_string()), (2027, 2, "applied".to_string())]
        );
        let applied = &plan.revisions[1];
        assert_eq!(
            (
                applied.replaced_source.as_str(),
                applied.diff.added.len(),
                applied.diff.removed.len()
            ),
            ("file", 16, 0)
        );
        // SZSE not published yet: it waits like a new year.
        let unpublished = RunInput {
            annual: vec![n.clone()],
            szse: BTreeMap::from([(2027, SzseYear::Fetched(vec![SzseMonth::Unpublished]))]),
            ..RunInput::default()
        };
        let plan = plan_run(&state, &unpublished, AutoApply::NewYearCrossChecked, 10);
        assert_eq!(
            (statuses(&plan), plan.revisions[0].reason.as_str()),
            (vec![(2027, 2, "pending".to_string())], REASON_WAITING_SZSE)
        );
        // auto_apply = never: an administrator decides.
        let plan = plan_run(&state, &input, AutoApply::Never, 10);
        assert_eq!(plan.revisions[0].reason, "auto_apply_off");
        // The file held a date the notice does not close: an administrator decides.
        let mut state = CalendarState::default();
        state.insert_revision(file_row(2027, &[d(2027, 1, 1), d(2027, 12, 31)], 5));
        let plan = plan_run(&state, &input, AutoApply::NewYearCrossChecked, 10);
        assert_eq!(statuses(&plan), [(2027, 2, "pending".to_string())]);
        assert_eq!(
            (
                plan.revisions[0].reason.as_str(),
                plan.revisions[0].diff.removed.clone()
            ),
            ("removes_dates", vec![d(2027, 12, 31)])
        );
        // An SSE version is never grown without an administrator.
        let mut state = CalendarState::default();
        state.insert_revision(CalendarRevisionRow {
            source: "sse".into(),
            source_url: "https://sse/old".into(),
            ..file_row(2027, &[d(2027, 1, 1)], 5)
        });
        let plan = plan_run(&state, &input, AutoApply::NewYearCrossChecked, 10);
        assert_eq!(
            (statuses(&plan), plan.revisions[0].reason.as_str()),
            (vec![(2027, 2, "pending".to_string())], "adds_dates")
        );
    }

    #[test]
    fn a_notice_breaking_the_checks_is_rejected_once() {
        let text = NOTICE_2026.replace("1月1日（星期四）", "1月1日（星期五）");
        let n = notice(2026, &text, "https://sse/c_2026.shtml");
        assert!(!needs_szse(&CalendarState::default(), &n));
        let mut state = CalendarState::default();
        let input = RunInput {
            annual: vec![n],
            ..RunInput::default()
        };
        let plan = plan_run(&state, &input, AutoApply::NewYearCrossChecked, 10);
        assert_eq!(statuses(&plan), [(2026, 1, "rejected".to_string())]);
        assert!(
            plan.revisions[0].reason.starts_with("V2: "),
            "{}",
            plan.revisions[0].reason
        );
        assert!(plan.outcomes[0].problem.is_some());
        for r in plan.revisions {
            state.insert_revision(r);
        }
        let again = plan_run(&state, &input, AutoApply::NewYearCrossChecked, 20);
        assert!(again.revisions.is_empty());
        assert!(again.outcomes[0].problem.is_some(), "still a problem of the page");
    }

    #[test]
    fn a_single_holiday_notice_is_compared_with_the_applied_version() {
        let applied: BTreeSet<NaiveDate> = parse_notice(2026, NOTICE_2026).unwrap().weekdays;
        let same = parse_notice(
            2026,
            "10月1日（星期四）至10月7日（星期三）休市，10月8日（星期四）起照常开市。",
        )
        .unwrap();
        assert_eq!(holiday_difference(&same, &applied), (vec![], vec![]));
        let longer = parse_notice(
            2026,
            "10月1日（星期四）至10月8日（星期四）休市，10月9日（星期五）起照常开市。",
        )
        .unwrap();
        assert_eq!(holiday_difference(&longer, &applied), (vec![d(2026, 10, 8)], vec![]));
        let shorter = parse_notice(
            2026,
            "10月1日（星期四）至10月6日（星期二）休市，10月7日（星期三）起照常开市。",
        )
        .unwrap();
        assert_eq!(holiday_difference(&shorter, &applied), (vec![], vec![d(2026, 10, 7)]));
        // The plan: a pending version of the applied dates with the change.
        let mut state = CalendarState::default();
        let dates: Vec<NaiveDate> = applied.iter().copied().collect();
        state.insert_revision(CalendarRevisionRow {
            source: "sse".into(),
            ..file_row(2026, &dates, 5)
        });
        let n = NoticeInput {
            parsed: longer,
            ..notice(2026, NOTICE_2026, "https://sse/c_holiday.shtml")
        };
        let input = RunInput {
            holiday: vec![n],
            ..RunInput::default()
        };
        let plan = plan_run(&state, &input, AutoApply::NewYearCrossChecked, 10);
        assert_eq!(statuses(&plan), [(2026, 2, "pending".to_string())]);
        assert_eq!(
            (
                plan.revisions[0].reason.as_str(),
                plan.revisions[0].holidays.len(),
                plan.revisions[0].diff.added.clone()
            ),
            ("adds_dates", 20, vec![d(2026, 10, 8)])
        );
        for r in plan.revisions {
            state.insert_revision(r);
        }
        assert!(
            plan_run(&state, &input, AutoApply::NewYearCrossChecked, 20)
                .revisions
                .is_empty(),
            "proposed once"
        );
    }

    #[test]
    fn szse_coming_days_against_the_calendar() {
        let mut state = CalendarState::default();
        state.insert_revision(file_row(2026, &[d(2026, 10, 1)], 5));
        let snap = state.snapshot(d(2026, 9, 28), true, 1, 1);
        let october = SzseMonth::Published(
            d(2026, 10, 1)
                .iter_days()
                .take_while(|x| x.month() == 10)
                .map(|x| (x, is_weekday(x) && x != d(2026, 10, 2)))
                .collect(),
        );
        assert_eq!(
            szse_differences(&snap, &[october.clone(), SzseMonth::Unpublished], d(2026, 9, 28)),
            (vec![d(2026, 10, 2)], vec![d(2026, 10, 1)])
        );
        assert_eq!(
            szse_differences(&snap, &[october], d(2026, 10, 3)),
            (vec![], vec![]),
            "past days are not compared"
        );
        assert_eq!(coming_months(d(2026, 12, 10)), [(2026, 12), (2027, 1)]);
        assert_eq!(coming_months(d(2026, 11, 30)), [(2026, 11), (2026, 12)]);
    }
}
