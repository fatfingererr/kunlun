//! The alerts of the trading calendar in force: computed from the state, the served snapshot
//! and what the crawler's recent runs found. Pure: the time is a parameter.
//!
//! | Event | Level | In force while |
//! |---|---|---|
//! | `calendar.next_year.missing` | `warn` from 15 December, `error` from 25 December | Next year has no applied version. From 1 January a year without an applied version is `error` all along, noting that only its 1 January is (provisionally) closed |
//! | `calendar.pending` | `warn` | A version waits for an administrator (a version waiting for SZSE to publish does not) |
//! | `calendar.mismatch` | `error` | A version waits because its dates differ from SZSE's (`szse_mismatch`) or from the year's applied version (`adds_dates`, `removes_dates`: an annual or single-holiday notice that differs), or the last run found SZSE's remaining days of this month and next month differing from the calendar |
//! | `calendar.fetch.failed` | `warn`, `error` from the [`FETCH_FAILED_ERROR_FROM`]th | The last runs failed in a row (network, HTTP status, timeout) |
//! | `calendar.layout.changed` | `error` | The last run read a page it could not use: a list without any holiday notice, a notice without any closure, a notice breaking V1–V6 (its version is rejected), an unreadable SZSE answer |
//! | `calendar.applied` | `info` | A version was applied within the last 24 hours |
//!
//! There is one alert per event; `since_us` is when it came into force (its earliest cause).

use chrono::{Datelike, NaiveDate};
use chrono_tz::Tz;
use kunlun_common::market::trading_calendar::validate::PendingReason;
use kunlun_common::market::trading_calendar::CalendarSnapshot;
use kunlun_common::quote::admin::AlertView;

use super::schedule::utc_us;
use super::state::{CalendarState, REASON_WAITING_SZSE};
use crate::store::rows::CalendarRevisionRow;

/// Next year has no applied version.
pub const EVENT_NEXT_YEAR_MISSING: &str = "calendar.next_year.missing";
/// A version waits for an administrator.
pub const EVENT_PENDING: &str = "calendar.pending";
/// The sources differ.
pub const EVENT_MISMATCH: &str = "calendar.mismatch";
/// The last runs failed.
pub const EVENT_FETCH_FAILED: &str = "calendar.fetch.failed";
/// A page could not be used.
pub const EVENT_LAYOUT_CHANGED: &str = "calendar.layout.changed";
/// A version was applied.
pub const EVENT_APPLIED: &str = "calendar.applied";
/// Level `info`.
pub const LEVEL_INFO: &str = "info";
/// Level `warn`.
pub const LEVEL_WARN: &str = "warn";
/// Level `error`.
pub const LEVEL_ERROR: &str = "error";
/// Day of December from which a missing next year is a warning.
pub const NEXT_YEAR_WARN_FROM: u32 = 15;
/// Day of December from which a missing next year is an error.
pub const NEXT_YEAR_ERROR_FROM: u32 = 25;
/// Failed runs in a row from which `calendar.fetch.failed` is an error.
pub const FETCH_FAILED_ERROR_FROM: u32 = 3;
/// How long `calendar.applied` stays (microseconds).
pub const APPLIED_FOR_US: i64 = 86_400_000_000;

/// A problem a run found, with when it was first found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Problem {
    /// First found (UTC unix microseconds)
    pub since_us: i64,
    /// What
    pub detail: String,
}

/// What the crawler's recent runs found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunFindings {
    /// Failed runs in a row
    pub failures: u32,
    /// Start of the first of them
    pub failing_since_us: i64,
    /// Why the last one failed
    pub last_error: String,
    /// A page the last run could not use
    pub layout: Option<Problem>,
    /// SZSE's coming days differing from the calendar
    pub mismatch: Option<Problem>,
}

fn alert(event: &str, level: &str, since_us: i64, detail: String) -> AlertView {
    AlertView {
        event: event.into(),
        level: level.into(),
        since_us,
        detail,
    }
}

fn is_mismatch_reason(reason: &str) -> bool {
    [
        PendingReason::SzseMismatch,
        PendingReason::Changed,
        PendingReason::Shrinks,
    ]
    .iter()
    .any(|r| r.as_str() == reason)
}

/// The missing-year alert at `today`.
fn missing_year(state: &CalendarState, snapshot: &CalendarSnapshot, tz: &Tz, today: NaiveDate) -> Option<AlertView> {
    let midnight = |m: u32, d: u32| {
        NaiveDate::from_ymd_opt(today.year(), m, d).map_or(0, |day| utc_us(tz, day.and_time(chrono::NaiveTime::MIN)))
    };
    let closed_note = |year: i32| {
        let new_year = NaiveDate::from_ymd_opt(year, 1, 1);
        if new_year.is_some_and(|d| snapshot.provisional.contains(&d)) {
            format!("only 1 January {year} is closed (provisionally)")
        } else {
            format!("no day of {year} is closed")
        }
    };
    let y = today.year();
    if state.applied(y).is_none() {
        return Some(alert(
            EVENT_NEXT_YEAR_MISSING,
            LEVEL_ERROR,
            midnight(1, 1),
            format!("{y} has no applied version; {}", closed_note(y)),
        ));
    }
    if today.month() != 12 || today.day() < NEXT_YEAR_WARN_FROM || state.applied(y + 1).is_some() {
        return None;
    }
    let (level, from) = if today.day() >= NEXT_YEAR_ERROR_FROM {
        (LEVEL_ERROR, NEXT_YEAR_ERROR_FROM)
    } else {
        (LEVEL_WARN, NEXT_YEAR_WARN_FROM)
    };
    Some(alert(
        EVENT_NEXT_YEAR_MISSING,
        level,
        midnight(12, from),
        format!("{} has no applied version yet; {}", y + 1, closed_note(y + 1)),
    ))
}

/// The alerts in force at `now_us` (`today` is its local day in `tz`).
pub fn compute(
    state: &CalendarState,
    snapshot: &CalendarSnapshot,
    runs: &RunFindings,
    tz: &Tz,
    today: NaiveDate,
    now_us: i64,
) -> Vec<AlertView> {
    let mut out = Vec::new();
    out.extend(missing_year(state, snapshot, tz, today));

    let waiting_for_admin: Vec<_> = state
        .pending()
        .into_iter()
        .filter(|r| r.reason != REASON_WAITING_SZSE)
        .collect();
    let describe = |rows: &[&CalendarRevisionRow]| {
        rows.iter()
            .map(|r| format!("{} revision {} ({})", r.year, r.revision, r.reason))
            .collect::<Vec<_>>()
            .join("; ")
    };
    let differing: Vec<_> = waiting_for_admin
        .iter()
        .copied()
        .filter(|r| is_mismatch_reason(&r.reason))
        .collect();
    let mut mismatch: Vec<String> = Vec::new();
    let mut mismatch_since = i64::MAX;
    if !differing.is_empty() {
        mismatch.push(format!("pending: {}", describe(&differing)));
        mismatch_since = differing.iter().map(|r| r.created_us).min().unwrap_or(now_us);
    }
    if let Some(p) = &runs.mismatch {
        mismatch.push(p.detail.clone());
        mismatch_since = mismatch_since.min(p.since_us);
    }
    if !mismatch.is_empty() {
        out.push(alert(EVENT_MISMATCH, LEVEL_ERROR, mismatch_since, mismatch.join("; ")));
    }
    if let Some(p) = &runs.layout {
        out.push(alert(EVENT_LAYOUT_CHANGED, LEVEL_ERROR, p.since_us, p.detail.clone()));
    }
    if runs.failures > 0 {
        let level = if runs.failures >= FETCH_FAILED_ERROR_FROM {
            LEVEL_ERROR
        } else {
            LEVEL_WARN
        };
        out.push(alert(
            EVENT_FETCH_FAILED,
            level,
            runs.failing_since_us,
            format!("{} failed runs in a row; last: {}", runs.failures, runs.last_error),
        ));
    }
    if !waiting_for_admin.is_empty() {
        let since = waiting_for_admin.iter().map(|r| r.created_us).min().unwrap_or(now_us);
        out.push(alert(
            EVENT_PENDING,
            LEVEL_WARN,
            since,
            format!("awaiting a decision: {}", describe(&waiting_for_admin)),
        ));
    }
    let recent: Vec<_> = state
        .years()
        .into_iter()
        .filter_map(|y| state.applied(y))
        .filter(|r| now_us.saturating_sub(r.decided_us) < APPLIED_FOR_US)
        .collect();
    if !recent.is_empty() {
        let since = recent.iter().map(|r| r.decided_us).max().unwrap_or(now_us);
        let detail = recent
            .iter()
            .map(|r| {
                let version = if r.calendar_version > 0 {
                    format!("calendar version {}", r.calendar_version)
                } else {
                    "calendar unchanged".to_string()
                };
                format!(
                    "{} revision {} from {}: {} holidays, {version}",
                    r.year,
                    r.revision,
                    r.source,
                    r.holidays.len()
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        out.push(alert(EVENT_APPLIED, LEVEL_INFO, since, detail));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar::state::{RevisionStatus, DECIDED_BY_AUTO};
    use chrono::TimeZone;
    use kunlun_common::market::trading_calendar::sha256_of;
    use kunlun_common::market::trading_calendar::validate::Diff;

    fn tz() -> Tz {
        "Asia/Shanghai".parse().unwrap()
    }

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn sh(y: i32, m: u32, day: u32, h: u32) -> i64 {
        tz().with_ymd_and_hms(y, m, day, h, 0, 0)
            .single()
            .unwrap()
            .timestamp_micros()
    }

    fn row(year: i32, revision: u32, status: RevisionStatus, reason: &str, at: i64) -> CalendarRevisionRow {
        let holidays = vec![d(year, 1, 1)];
        CalendarRevisionRow {
            market: "cna".into(),
            year,
            revision,
            status: status.as_str().into(),
            source: "sse".into(),
            source_url: String::new(),
            notice_title: String::new(),
            notice_date: 0,
            content_sha256: sha256_of(&holidays, &[]),
            weekend_closures: vec![],
            cross_check: "szse_match".into(),
            diff: Diff::default(),
            replaced_source: String::new(),
            reason: reason.into(),
            decided_by: DECIDED_BY_AUTO.into(),
            calendar_version: 2,
            created_us: at,
            decided_us: at,
            holidays,
        }
    }

    /// The state with 2026 applied long ago, at `today` (noon in Shanghai).
    fn at(state: &CalendarState, today: NaiveDate, runs: &RunFindings) -> Vec<(String, String)> {
        let now = sh(today.year(), today.month(), today.day(), 12);
        let snapshot = state.snapshot(today, true, 2, now);
        compute(state, &snapshot, runs, &tz(), today, now)
            .into_iter()
            .map(|a| (a.event, a.level))
            .collect()
    }

    fn applied_2026() -> CalendarState {
        let mut s = CalendarState::default();
        s.insert_revision(row(2026, 1, RevisionStatus::Applied, "bootstrap", sh(2026, 1, 2, 12)));
        s
    }

    fn pair(e: &str, l: &str) -> (String, String) {
        (e.to_string(), l.to_string())
    }

    #[test]
    fn a_missing_next_year_warns_then_errs() {
        let s = applied_2026();
        let none = RunFindings::default();
        assert_eq!(at(&s, d(2026, 12, 14), &none), vec![]);
        assert_eq!(
            at(&s, d(2026, 12, 15), &none),
            vec![pair(EVENT_NEXT_YEAR_MISSING, LEVEL_WARN)]
        );
        assert_eq!(
            at(&s, d(2026, 12, 24), &none),
            vec![pair(EVENT_NEXT_YEAR_MISSING, LEVEL_WARN)]
        );
        assert_eq!(
            at(&s, d(2026, 12, 25), &none),
            vec![pair(EVENT_NEXT_YEAR_MISSING, LEVEL_ERROR)]
        );
        let now = sh(2027, 1, 1, 12);
        let snapshot = s.snapshot(d(2027, 1, 1), true, 2, now);
        let a = compute(&s, &snapshot, &none, &tz(), d(2027, 1, 1), now);
        assert_eq!(
            (a[0].event.as_str(), a[0].level.as_str(), a[0].since_us),
            (EVENT_NEXT_YEAR_MISSING, LEVEL_ERROR, sh(2027, 1, 1, 0))
        );
        assert!(a[0].detail.contains("only 1 January 2027 is closed"), "{}", a[0].detail);
        // The warning's start, and its end once next year is applied.
        let now = sh(2026, 12, 20, 12);
        let a = compute(
            &s,
            &s.snapshot(d(2026, 12, 20), true, 2, now),
            &none,
            &tz(),
            d(2026, 12, 20),
            now,
        );
        assert_eq!(a[0].since_us, sh(2026, 12, 15, 0));
        let mut both = s.clone();
        both.insert_revision(row(
            2027,
            1,
            RevisionStatus::Applied,
            "cross_checked",
            sh(2026, 12, 23, 20),
        ));
        assert_eq!(at(&both, d(2026, 12, 28), &none), vec![]);
    }

    #[test]
    fn failed_runs_warn_then_err() {
        let s = applied_2026();
        let runs = |n| RunFindings {
            failures: n,
            failing_since_us: 5,
            last_error: "list: HTTP 403".into(),
            ..RunFindings::default()
        };
        assert_eq!(
            at(&s, d(2026, 11, 9), &runs(1)),
            vec![pair(EVENT_FETCH_FAILED, LEVEL_WARN)]
        );
        assert_eq!(
            at(&s, d(2026, 11, 9), &runs(2)),
            vec![pair(EVENT_FETCH_FAILED, LEVEL_WARN)]
        );
        assert_eq!(
            at(&s, d(2026, 11, 9), &runs(3)),
            vec![pair(EVENT_FETCH_FAILED, LEVEL_ERROR)]
        );
        let layout = RunFindings {
            layout: Some(Problem {
                since_us: 7,
                detail: "list: no notice".into(),
            }),
            ..RunFindings::default()
        };
        assert_eq!(
            at(&s, d(2026, 11, 9), &layout),
            vec![pair(EVENT_LAYOUT_CHANGED, LEVEL_ERROR)]
        );
    }

    #[test]
    fn pending_versions_and_mismatches() {
        let mut s = applied_2026();
        // Waiting for SZSE needs nobody.
        s.insert_revision(row(
            2027,
            1,
            RevisionStatus::Pending,
            REASON_WAITING_SZSE,
            sh(2026, 11, 9, 8),
        ));
        assert_eq!(at(&s, d(2026, 11, 9), &RunFindings::default()), vec![]);
        s.insert_revision(row(
            2026,
            2,
            RevisionStatus::Pending,
            "szse_unavailable",
            sh(2026, 11, 9, 9),
        ));
        assert_eq!(
            at(&s, d(2026, 11, 9), &RunFindings::default()),
            vec![pair(EVENT_PENDING, LEVEL_WARN)]
        );
        s.insert_revision(row(
            2026,
            3,
            RevisionStatus::Pending,
            "removes_dates",
            sh(2026, 11, 9, 10),
        ));
        assert_eq!(
            at(&s, d(2026, 11, 9), &RunFindings::default()),
            vec![pair(EVENT_MISMATCH, LEVEL_ERROR), pair(EVENT_PENDING, LEVEL_WARN)]
        );
        let now = sh(2026, 11, 9, 12);
        let a = compute(
            &s,
            &s.snapshot(d(2026, 11, 9), true, 2, now),
            &RunFindings::default(),
            &tz(),
            d(2026, 11, 9),
            now,
        );
        assert_eq!(
            (a[0].since_us, a[1].since_us),
            (sh(2026, 11, 9, 10), sh(2026, 11, 9, 9))
        );
        assert!(
            a[1].detail.contains("2026 revision 2 (szse_unavailable)") && !a[1].detail.contains("waiting_szse"),
            "{}",
            a[1].detail
        );
        // SZSE's coming days differ: a mismatch without any pending version.
        let runs = RunFindings {
            mismatch: Some(Problem {
                since_us: 3,
                detail: "SZSE closes 2026-12-24".into(),
            }),
            ..RunFindings::default()
        };
        let a = compute(
            &applied_2026(),
            &applied_2026().snapshot(d(2026, 11, 9), true, 2, now),
            &runs,
            &tz(),
            d(2026, 11, 9),
            now,
        );
        assert_eq!(
            (a[0].event.as_str(), a[0].since_us, a[0].detail.as_str()),
            (EVENT_MISMATCH, 3, "SZSE closes 2026-12-24")
        );
    }

    #[test]
    fn an_applied_version_is_announced_for_a_day() {
        let mut s = applied_2026();
        s.insert_revision(row(
            2027,
            1,
            RevisionStatus::Applied,
            "cross_checked",
            sh(2026, 12, 23, 20),
        ));
        let now = sh(2026, 12, 24, 19);
        let a = compute(
            &s,
            &s.snapshot(d(2026, 12, 24), true, 3, now),
            &RunFindings::default(),
            &tz(),
            d(2026, 12, 24),
            now,
        );
        assert_eq!(a.len(), 1);
        assert_eq!(
            (a[0].event.as_str(), a[0].level.as_str(), a[0].since_us),
            (EVENT_APPLIED, LEVEL_INFO, sh(2026, 12, 23, 20))
        );
        assert_eq!(a[0].detail, "2027 revision 1 from sse: 1 holidays, calendar version 2");
        assert_eq!(
            at(&s, d(2026, 12, 24), &RunFindings::default()),
            vec![pair(EVENT_APPLIED, LEVEL_INFO)],
            "noon: within 24 hours"
        );
        let now = sh(2026, 12, 24, 21);
        assert!(compute(
            &s,
            &s.snapshot(d(2026, 12, 24), true, 3, now),
            &RunFindings::default(),
            &tz(),
            d(2026, 12, 24),
            now
        )
        .is_empty());
    }
}
