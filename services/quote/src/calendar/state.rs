//! The trading calendar's state, rebuilt from the store's rows: the versions of each year, the
//! emergency changes, the effective calendar and the status views. Pure: no IO and no clock (the
//! time and today's date are parameters).
//!
//! | Rows | State |
//! |---|---|
//! | `quote_calendar_revision` | Each `(year, revision)` has one row per status it went through; its status is the row with the latest `decided_us` (on a tie the later status: pending, then applied or rejected, then superseded). Rows of an unknown status or another market are left out |
//! | `quote_calendar_override` | An emergency change is in force while its `create` row has no `revoke` row |
//! | `quote_calendar_fetch` | The newest [`RECENT_FETCHES`] requests, for the views |
//!
//! - **Applied version** of a year: among its versions whose status is `applied`, the one decided
//!   last (then the highest revision).
//! - **Effective calendar** ([`CalendarState::effective`]): the dates of every applied version,
//!   the emergency changes in force applied to them, and the provisional days: 1 January of this
//!   year and next year when the year has no applied version and the day is a weekday (only with
//!   `provisional_new_year`). See [`kunlun_common::market::trading_calendar::effective`].
//! - **Version** ([`CalendarState::version`]): the largest `calendar_version` of the rows; every
//!   row records the version of the effective calendar it produced (0 when it changed nothing).
//!
//! | [`YearState`] | When |
//! |---|---|
//! | `applied` | The year has an applied version (a version waiting besides it is listed in `pending`) |
//! | `waiting_szse` | No applied version; every pending version waits for the SZSE calendar ([`REASON_WAITING_SZSE`]) |
//! | `pending_admin` | No applied version; a pending version waits for an administrator |
//! | `missing` | No applied and no pending version |

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use chrono::{Datelike, NaiveDate};
use kunlun_common::market::trading_calendar::validate::diff;
use kunlun_common::market::trading_calendar::{
    effective, is_weekday, sha256_of, CalendarSnapshot, OverrideView, CALENDAR_MARKET,
};
use kunlun_common::quote::admin::{
    CalendarStatus, PendingRevision, YearState, YearStatus, MAX_STATUS_DATES, MAX_STATUS_OVERRIDES, MAX_STATUS_PENDING,
    MAX_STATUS_YEARS, MAX_UPCOMING_HOLIDAYS,
};

use crate::store::rows::{day_of_number, CalendarFetchRow, CalendarOverrideRow, CalendarRevisionRow};
use crate::store::CalendarRows;

/// Requests kept for the views.
pub const RECENT_FETCHES: usize = 20;
/// `reason` of the versions imported from the holiday file.
pub const REASON_BOOTSTRAP: &str = "bootstrap";
/// `reason` of a new year's pending version that waits for SZSE to publish the year (the
/// schedule tries again by itself; no administrator is needed).
pub const REASON_WAITING_SZSE: &str = "waiting_szse";
/// `decided_by` of the versions the service applies by itself.
pub const DECIDED_BY_AUTO: &str = "auto";
/// `action` of an emergency change.
pub const ACTION_CREATE: &str = "create";
/// `action` of the revocation of an emergency change.
pub const ACTION_REVOKE: &str = "revoke";

/// Status of a version of a year.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RevisionStatus {
    /// Waiting: for SZSE ([`REASON_WAITING_SZSE`]) or for an administrator
    Pending,
    /// In effect
    Applied,
    /// Not used (a check failed, or an administrator refused it)
    Rejected,
    /// Replaced: an applied version by a later applied one, a pending version by a later
    /// version of its year
    Superseded,
}

impl RevisionStatus {
    /// Stored literal: `pending`, `applied`, `rejected`, `superseded`.
    pub const fn as_str(self) -> &'static str {
        match self {
            RevisionStatus::Pending => "pending",
            RevisionStatus::Applied => "applied",
            RevisionStatus::Rejected => "rejected",
            RevisionStatus::Superseded => "superseded",
        }
    }

    /// Parse a stored literal.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(RevisionStatus::Pending),
            "applied" => Some(RevisionStatus::Applied),
            "rejected" => Some(RevisionStatus::Rejected),
            "superseded" => Some(RevisionStatus::Superseded),
            _ => None,
        }
    }

    /// Order of two statuses decided at the same time.
    const fn rank(self) -> u8 {
        match self {
            RevisionStatus::Pending => 0,
            RevisionStatus::Applied | RevisionStatus::Rejected => 1,
            RevisionStatus::Superseded => 2,
        }
    }
}

/// Which years and how many entries a status lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusScope {
    /// Every year with a version, last year, this year and next year; nothing is cut (the admin
    /// interface)
    All,
    /// Last year, this year, next year and the years with a pending version, within the limits
    /// of a K31 answer
    Recent,
}

/// The rows of one emergency change.
#[derive(Debug, Clone, Default)]
struct Override {
    create: Option<CalendarOverrideRow>,
    revoke: Option<CalendarOverrideRow>,
}

/// The state of the A-share trading calendar (see the module documentation).
#[derive(Debug, Clone, Default)]
pub struct CalendarState {
    revisions: BTreeMap<(i32, u32), Vec<CalendarRevisionRow>>,
    overrides: BTreeMap<i64, Override>,
    fetches: VecDeque<CalendarFetchRow>,
    version: u64,
}

/// The provisional years at `today`: this year and next year, or none without
/// `provisional_new_year`.
pub fn provisional_years(today: NaiveDate, provisional_new_year: bool) -> Vec<i32> {
    if provisional_new_year {
        vec![today.year(), today.year() + 1]
    } else {
        Vec::new()
    }
}

/// The first `n` weekday closures of `snapshot` (holidays and provisional days) from `today` on.
pub fn upcoming(snapshot: &CalendarSnapshot, today: NaiveDate, n: usize) -> Vec<NaiveDate> {
    let all: BTreeSet<NaiveDate> = snapshot.holidays.iter().chain(&snapshot.provisional).copied().collect();
    all.into_iter()
        .filter(|d| *d >= today && is_weekday(*d))
        .take(n)
        .collect()
}

/// Whether two snapshots serve the same calendar: the same dates (`sha256`), the same years
/// with an applied version and the same emergency changes. The version and the time are not
/// compared.
pub fn same_calendar(a: &CalendarSnapshot, b: &CalendarSnapshot) -> bool {
    a.sha256 == b.sha256 && a.years == b.years && a.overrides == b.overrides
}

impl CalendarState {
    /// The state of `rows`.
    pub fn from_rows(rows: CalendarRows) -> Self {
        let mut s = Self::default();
        for r in rows.revisions {
            s.insert_revision(r);
        }
        for o in rows.overrides {
            s.insert_override(o);
        }
        for f in rows.fetches {
            s.insert_fetch(f);
        }
        s
    }

    /// Add a version row; a row of another market, or a second row of the same key, is ignored.
    pub fn insert_revision(&mut self, row: CalendarRevisionRow) {
        if row.market != CALENDAR_MARKET {
            return;
        }
        self.version = self.version.max(row.calendar_version);
        let rows = self.revisions.entry((row.year, row.revision)).or_default();
        if !rows.iter().any(|r| r.status == row.status) {
            rows.push(row);
        }
    }

    /// Add an emergency change row; a row of another market, of an unknown action, or a second
    /// row of the same key is ignored.
    pub fn insert_override(&mut self, row: CalendarOverrideRow) {
        if row.market != CALENDAR_MARKET {
            return;
        }
        self.version = self.version.max(row.calendar_version);
        let entry = self.overrides.entry(row.id).or_default();
        let slot = match row.action.as_str() {
            ACTION_CREATE => &mut entry.create,
            ACTION_REVOKE => &mut entry.revoke,
            _ => {
                return;
            }
        };
        if slot.is_none() {
            *slot = Some(row);
        }
    }

    /// Add a request; only the newest [`RECENT_FETCHES`] are kept.
    pub fn insert_fetch(&mut self, row: CalendarFetchRow) {
        self.fetches.push_back(row);
        while self.fetches.len() > RECENT_FETCHES {
            self.fetches.pop_front();
        }
    }

    /// The newest requests, oldest first.
    pub fn fetches(&self) -> impl Iterator<Item = &CalendarFetchRow> {
        self.fetches.iter()
    }

    /// The largest `calendar_version` of the rows (0 without any).
    pub fn version(&self) -> u64 {
        self.version
    }

    /// When `version` took effect: the latest `decided_us` or `at_us` of the rows that recorded
    /// it; `None` for version 0 or a version no row records.
    pub fn version_time(&self, version: u64) -> Option<i64> {
        if version == 0 {
            return None;
        }
        let revisions = self
            .revisions
            .values()
            .flatten()
            .filter(|r| r.calendar_version == version)
            .map(|r| r.decided_us);
        let overrides = self
            .overrides
            .values()
            .flat_map(|o| o.create.iter().chain(&o.revoke))
            .filter(|o| o.calendar_version == version)
            .map(|o| o.at_us);
        revisions.chain(overrides).max()
    }

    /// The row giving the status of a version.
    fn current_of(rows: &[CalendarRevisionRow]) -> Option<(&CalendarRevisionRow, RevisionStatus)> {
        rows.iter()
            .filter_map(|r| RevisionStatus::parse(&r.status).map(|s| (r, s)))
            .max_by_key(|(r, s)| (r.decided_us, s.rank()))
    }

    /// The row giving the status of version `revision` of `year`.
    pub fn current(&self, year: i32, revision: u32) -> Option<(&CalendarRevisionRow, RevisionStatus)> {
        self.revisions
            .get(&(year, revision))
            .and_then(|rows| Self::current_of(rows))
    }

    /// Every version with its status row, by year and revision.
    fn versions(&self) -> impl Iterator<Item = (&CalendarRevisionRow, RevisionStatus)> {
        self.revisions.values().filter_map(|rows| Self::current_of(rows))
    }

    /// Every version of `year` with its status row, by revision.
    pub fn versions_of(&self, year: i32) -> Vec<(&CalendarRevisionRow, RevisionStatus)> {
        self.revisions
            .range((year, 0)..=(year, u32::MAX))
            .filter_map(|(_, rows)| Self::current_of(rows))
            .collect()
    }

    /// Whether an emergency change with this id was recorded (in force or revoked).
    pub fn has_override(&self, id: i64) -> bool {
        self.overrides.contains_key(&id)
    }

    /// The applied version of `year`.
    pub fn applied(&self, year: i32) -> Option<&CalendarRevisionRow> {
        self.versions()
            .filter(|(r, s)| r.year == year && *s == RevisionStatus::Applied)
            .map(|(r, _)| r)
            .max_by_key(|r| (r.decided_us, r.revision))
    }

    /// Every year with an applied version and its dates.
    pub fn applied_dates(&self) -> BTreeMap<i32, BTreeSet<NaiveDate>> {
        self.years()
            .into_iter()
            .filter_map(|y| self.applied(y).map(|r| (y, r.holidays.iter().copied().collect())))
            .collect()
    }

    /// Versions whose status is `pending`, by year and revision.
    pub fn pending(&self) -> Vec<&CalendarRevisionRow> {
        self.versions()
            .filter(|(_, s)| *s == RevisionStatus::Pending)
            .map(|(r, _)| r)
            .collect()
    }

    /// Years with at least one version, ascending.
    pub fn years(&self) -> BTreeSet<i32> {
        self.revisions.keys().map(|(y, _)| *y).collect()
    }

    /// The number the next version of `year` gets.
    pub fn next_revision(&self, year: i32) -> u32 {
        self.revisions
            .range((year, 0)..=(year, u32::MAX))
            .map(|((_, r), _)| *r)
            .max()
            .map_or(1, |r| r.saturating_add(1))
    }

    /// The emergency changes in force, by id.
    pub fn overrides_in_force(&self) -> Vec<OverrideView> {
        self.overrides
            .values()
            .filter(|o| o.revoke.is_none())
            .filter_map(|o| o.create.as_ref())
            .map(|c| OverrideView {
                id: c.id,
                date: c.day,
                closed: c.closed,
                reason: c.reason.clone(),
                actor: c.actor.clone(),
                created_us: c.at_us,
            })
            .collect()
    }

    /// State of `year`.
    pub fn year_state(&self, year: i32) -> YearState {
        if self.applied(year).is_some() {
            return YearState::Applied;
        }
        let pending: Vec<&CalendarRevisionRow> = self.pending().into_iter().filter(|r| r.year == year).collect();
        if pending.is_empty() {
            YearState::Missing
        } else if pending.iter().all(|r| r.reason == REASON_WAITING_SZSE) {
            YearState::WaitingSzse
        } else {
            YearState::PendingAdmin
        }
    }

    /// The effective calendar at `today`: `(holidays, provisional)`, both ascending.
    pub fn effective(&self, today: NaiveDate, provisional_new_year: bool) -> (Vec<NaiveDate>, Vec<NaiveDate>) {
        effective(
            &self.applied_dates(),
            &self.overrides_in_force(),
            &provisional_years(today, provisional_new_year),
        )
    }

    /// The snapshot of the effective calendar at `today`, numbered `version`, built at `as_of_us`.
    pub fn snapshot(
        &self,
        today: NaiveDate,
        provisional_new_year: bool,
        version: u64,
        as_of_us: i64,
    ) -> CalendarSnapshot {
        let (holidays, provisional) = self.effective(today, provisional_new_year);
        CalendarSnapshot {
            market: CALENDAR_MARKET.into(),
            version,
            sha256: sha256_of(&holidays, &provisional),
            years: self.applied_dates().into_keys().collect(),
            holidays,
            provisional,
            overrides: self.overrides_in_force(),
            as_of_us,
        }
    }

    fn year_status(&self, year: i32, snapshot: &CalendarSnapshot) -> YearStatus {
        let state = self.year_state(year);
        let some = |s: &str| (!s.is_empty()).then(|| s.to_string());
        match self.applied(year) {
            Some(a) => YearStatus {
                year,
                state,
                revision: Some(a.revision),
                source: some(&a.source),
                decided_by: some(&a.decided_by),
                applied_us: Some(a.decided_us),
                holiday_count: Some(u32::try_from(a.holidays.len()).unwrap_or(u32::MAX)),
                cross_check: some(&a.cross_check),
                notice_title: some(&a.notice_title),
                notice_date: day_of_number(a.notice_date),
                replaced_source: some(&a.replaced_source),
                provisional: Vec::new(),
            },
            None => YearStatus {
                year,
                state,
                provisional: snapshot
                    .provisional
                    .iter()
                    .copied()
                    .filter(|d| d.year() == year)
                    .collect(),
                ..YearStatus::default()
            },
        }
    }

    fn pending_view(&self, r: &CalendarRevisionRow) -> PendingRevision {
        let applied: BTreeSet<NaiveDate> = self
            .applied(r.year)
            .map(|a| a.holidays.iter().copied().collect())
            .unwrap_or_default();
        let new: BTreeSet<NaiveDate> = r.holidays.iter().copied().collect();
        let d = diff(&new, &applied);
        PendingRevision {
            year: r.year,
            revision: r.revision,
            created_us: r.created_us,
            reason: r.reason.clone(),
            cross_check: r.cross_check.clone(),
            added: d.added,
            removed: d.removed,
            source_url: r.source_url.clone(),
            notice_title: r.notice_title.clone(),
        }
    }

    /// The status of the calendar served as `snapshot`, read at `as_of_us` (today is `today`).
    /// The crawl fields (`last_run`, `next_run_us`, `retry`, `alerts`) are left empty.
    pub fn status(
        &self,
        snapshot: &CalendarSnapshot,
        today: NaiveDate,
        as_of_us: i64,
        scope: StatusScope,
    ) -> CalendarStatus {
        let y = today.year();
        let pending = self.pending();
        let mut years: BTreeSet<i32> = (y - 1..=y + 1).collect();
        match scope {
            StatusScope::All => years.extend(self.years()),
            StatusScope::Recent => years.extend(pending.iter().map(|r| r.year)),
        }
        let mut years: Vec<YearStatus> = years.into_iter().map(|year| self.year_status(year, snapshot)).collect();
        let mut pending: Vec<PendingRevision> = pending.into_iter().map(|r| self.pending_view(r)).collect();
        let mut overrides = snapshot.overrides.clone();
        if scope == StatusScope::Recent {
            // The latest entries stay: years and pending versions ascend, emergency changes by id.
            years.drain(..years.len().saturating_sub(MAX_STATUS_YEARS));
            pending.drain(..pending.len().saturating_sub(MAX_STATUS_PENDING));
            overrides.drain(..overrides.len().saturating_sub(MAX_STATUS_OVERRIDES));
            for ys in &mut years {
                ys.provisional.truncate(MAX_STATUS_DATES);
            }
            for p in &mut pending {
                p.added.truncate(MAX_STATUS_DATES);
                p.removed.truncate(MAX_STATUS_DATES);
            }
        }
        CalendarStatus {
            market: CALENDAR_MARKET.into(),
            as_of_us,
            enabled: true,
            calendar_version: snapshot.version,
            sha256: snapshot.sha256.clone(),
            version_applied_us: snapshot.as_of_us,
            years,
            pending,
            last_run: None,
            next_run_us: None,
            retry: None,
            alerts: Vec::new(),
            overrides,
            upcoming_holidays: upcoming(snapshot, today, MAX_UPCOMING_HOLIDAYS),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::market::trading_calendar::validate::Diff;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    /// The 2026 weekday holidays of the holiday file.
    fn h2026() -> Vec<NaiveDate> {
        vec![
            d(2026, 1, 1),
            d(2026, 1, 2),
            d(2026, 2, 16),
            d(2026, 2, 17),
            d(2026, 2, 18),
            d(2026, 2, 19),
            d(2026, 2, 20),
            d(2026, 2, 23),
            d(2026, 4, 6),
            d(2026, 5, 1),
            d(2026, 5, 4),
            d(2026, 5, 5),
            d(2026, 6, 19),
            d(2026, 9, 25),
            d(2026, 10, 1),
            d(2026, 10, 2),
            d(2026, 10, 5),
            d(2026, 10, 6),
            d(2026, 10, 7),
        ]
    }

    fn rev(
        year: i32,
        revision: u32,
        status: RevisionStatus,
        holidays: Vec<NaiveDate>,
        version: u64,
        at: i64,
    ) -> CalendarRevisionRow {
        CalendarRevisionRow {
            market: "cna".into(),
            year,
            revision,
            status: status.as_str().into(),
            source: "file".into(),
            source_url: String::new(),
            notice_title: String::new(),
            notice_date: 0,
            content_sha256: sha256_of(&holidays, &[]),
            weekend_closures: vec![],
            cross_check: "skipped".into(),
            diff: Diff::default(),
            replaced_source: String::new(),
            reason: REASON_BOOTSTRAP.into(),
            decided_by: if status == RevisionStatus::Pending {
                String::new()
            } else {
                DECIDED_BY_AUTO.into()
            },
            calendar_version: version,
            created_us: at,
            decided_us: at,
            holidays,
        }
    }

    fn ov(id: i64, action: &str, day: NaiveDate, closed: bool, version: u64, at: i64) -> CalendarOverrideRow {
        CalendarOverrideRow {
            id,
            action: action.into(),
            market: "cna".into(),
            day,
            closed,
            reason: "typhoon".into(),
            actor: "ops".into(),
            calendar_version: version,
            at_us: at,
        }
    }

    fn fetch(at: i64) -> CalendarFetchRow {
        CalendarFetchRow {
            fetched_us: at,
            kind: "sse_list".into(),
            url: "https://example.invalid/disclosure/dealinstruc/closed/list/".into(),
            http_status: 200,
            bytes: 10,
            content_sha256: String::new(),
            outcome: "ok".into(),
            detail: String::new(),
        }
    }

    const TODAY: (i32, u32, u32) = (2026, 11, 9);

    fn today() -> NaiveDate {
        d(TODAY.0, TODAY.1, TODAY.2)
    }

    #[test]
    fn the_effective_calendar_is_the_versions_the_overrides_and_the_provisional_days() {
        let mut s = CalendarState::default();
        s.insert_revision(rev(2026, 1, RevisionStatus::Applied, h2026(), 1, 10));
        let (holidays, provisional) = s.effective(today(), true);
        assert_eq!(holidays, h2026());
        assert_eq!(
            provisional,
            vec![d(2027, 1, 1)],
            "2026 is applied; 2027-01-01 is a Friday"
        );
        // An emergency closure and a reopened holiday; a revoked change has no effect.
        s.insert_override(ov(100, ACTION_CREATE, d(2026, 11, 20), true, 2, 100));
        s.insert_override(ov(200, ACTION_CREATE, d(2026, 10, 7), false, 3, 200));
        s.insert_override(ov(300, ACTION_CREATE, d(2026, 12, 1), true, 4, 300));
        s.insert_override(ov(300, ACTION_REVOKE, d(2026, 12, 1), true, 5, 400));
        let (holidays, _) = s.effective(today(), true);
        assert!(holidays.contains(&d(2026, 11, 20)));
        assert!(!holidays.contains(&d(2026, 10, 7)));
        assert!(!holidays.contains(&d(2026, 12, 1)));
        assert_eq!(
            s.overrides_in_force().iter().map(|o| o.id).collect::<Vec<_>>(),
            [100, 200]
        );
        assert!(
            s.has_override(300) && !s.has_override(301),
            "a revoked change keeps its id"
        );
        // Without provisional_new_year no provisional day.
        assert!(s.effective(today(), false).1.is_empty());
        // 2028-01-01 is a Saturday: no provisional day for 2028 in 2027.
        assert_eq!(s.effective(d(2027, 6, 1), true).1, vec![d(2027, 1, 1)]);
        let snap = s.snapshot(today(), true, 5, 999);
        snap.validate().unwrap();
        assert_eq!(
            (snap.years.clone(), snap.version, snap.as_of_us, snap.overrides.len()),
            (vec![2026], 5, 999, 2)
        );
    }

    #[test]
    fn the_latest_row_of_a_revision_is_its_status() {
        let mut s = CalendarState::default();
        let pending = CalendarRevisionRow {
            reason: "szse_mismatch".into(),
            ..rev(2027, 1, RevisionStatus::Pending, vec![d(2027, 1, 1)], 0, 100)
        };
        s.insert_revision(pending.clone());
        assert_eq!(s.current(2027, 1).map(|(_, st)| st), Some(RevisionStatus::Pending));
        assert_eq!(s.year_state(2027), YearState::PendingAdmin);
        s.insert_revision(rev(2027, 1, RevisionStatus::Applied, vec![d(2027, 1, 1)], 7, 200));
        assert_eq!(
            s.current(2027, 1).map(|(r, st)| (st, r.decided_us)),
            Some((RevisionStatus::Applied, 200))
        );
        assert_eq!(s.year_state(2027), YearState::Applied);
        assert!(s.pending().is_empty());
        // A second row with the same key is ignored; an unknown status is left out.
        s.insert_revision(rev(2027, 1, RevisionStatus::Applied, vec![], 9, 300));
        s.insert_revision(CalendarRevisionRow {
            status: "archived".into(),
            ..rev(2027, 1, RevisionStatus::Applied, vec![], 0, 400)
        });
        assert_eq!(s.applied(2027).map(|r| r.holidays.len()), Some(1));
        // A later version applied: the earlier one is superseded, the later one is in effect.
        s.insert_revision(rev(
            2027,
            2,
            RevisionStatus::Applied,
            vec![d(2027, 1, 1), d(2027, 2, 8)],
            10,
            500,
        ));
        s.insert_revision(rev(2027, 1, RevisionStatus::Superseded, vec![d(2027, 1, 1)], 0, 500));
        assert_eq!(
            s.current(2027, 1).map(|(_, st)| st),
            Some(RevisionStatus::Superseded),
            "on a tie the later status"
        );
        assert_eq!(s.applied(2027).map(|r| r.revision), Some(2));
        let versions: Vec<(u32, RevisionStatus)> = s
            .versions_of(2027)
            .into_iter()
            .map(|(r, st)| (r.revision, st))
            .collect();
        assert_eq!(
            versions,
            [(1, RevisionStatus::Superseded), (2, RevisionStatus::Applied)]
        );
        assert!(s.versions_of(2026).is_empty());
        assert_eq!(s.next_revision(2027), 3);
        assert_eq!(s.next_revision(2028), 1);
        // Rows of another market are ignored.
        s.insert_revision(CalendarRevisionRow {
            market: "fx".into(),
            ..rev(2027, 3, RevisionStatus::Applied, vec![], 99, 600)
        });
        assert_eq!(s.next_revision(2027), 3);
    }

    #[test]
    fn the_version_is_the_largest_of_the_rows() {
        let mut rows = CalendarRows::default();
        rows.revisions
            .push(rev(2025, 1, RevisionStatus::Applied, vec![d(2025, 1, 1)], 2, 20));
        rows.revisions
            .push(rev(2026, 1, RevisionStatus::Applied, h2026(), 1, 10));
        rows.revisions
            .push(rev(2026, 2, RevisionStatus::Pending, h2026(), 0, 30));
        rows.overrides.push(ov(40, ACTION_CREATE, d(2026, 11, 20), true, 3, 40));
        rows.overrides.push(ov(40, ACTION_REVOKE, d(2026, 11, 20), true, 4, 50));
        rows.fetches = (0..25).map(fetch).collect();
        let s = CalendarState::from_rows(rows);
        assert_eq!(s.version(), 4);
        assert_eq!(s.version_time(4), Some(50));
        assert_eq!(s.version_time(2), Some(20));
        assert_eq!((s.version_time(0), s.version_time(9)), (None, None));
        assert_eq!(s.years(), [2025, 2026].into());
        assert_eq!(s.applied_dates().keys().copied().collect::<Vec<_>>(), [2025, 2026]);
        assert_eq!(s.fetches().count(), RECENT_FETCHES);
        assert_eq!(s.fetches().next().map(|f| f.fetched_us), Some(5), "the newest are kept");
        assert!(s.overrides_in_force().is_empty());
    }

    #[test]
    fn year_states_and_the_status_view() {
        let mut s = CalendarState::default();
        s.insert_revision(rev(2025, 1, RevisionStatus::Applied, vec![d(2025, 1, 1)], 1, 10));
        s.insert_revision(CalendarRevisionRow {
            source: "sse".into(),
            replaced_source: "file".into(),
            notice_date: 20251222,
            notice_title: "关于上海证券交易所2026年部分节假日休市安排的通知".into(),
            cross_check: "szse_match".into(),
            ..rev(2026, 1, RevisionStatus::Applied, h2026(), 1, 10)
        });
        let waiting = CalendarRevisionRow {
            reason: REASON_WAITING_SZSE.into(),
            cross_check: "szse_unpublished".into(),
            ..rev(
                2027,
                1,
                RevisionStatus::Pending,
                vec![d(2027, 1, 1), d(2027, 2, 8)],
                0,
                20,
            )
        };
        s.insert_revision(waiting);
        assert_eq!(s.year_state(2025), YearState::Applied);
        assert_eq!(s.year_state(2027), YearState::WaitingSzse);
        assert_eq!(s.year_state(2028), YearState::Missing);
        s.insert_revision(CalendarRevisionRow {
            reason: "szse_mismatch".into(),
            ..rev(2028, 1, RevisionStatus::Pending, vec![d(2028, 1, 3)], 0, 30)
        });
        assert_eq!(s.year_state(2028), YearState::PendingAdmin);
        // A rejected version leaves the year missing.
        s.insert_revision(rev(2029, 1, RevisionStatus::Rejected, vec![], 0, 40));
        assert_eq!(s.year_state(2029), YearState::Missing);

        let snap = s.snapshot(today(), true, 3, 50);
        assert_eq!(snap.provisional, vec![d(2027, 1, 1)]);
        let all = s.status(&snap, today(), 60, StatusScope::All);
        all.validate().unwrap();
        let years: Vec<(i32, YearState)> = all.years.iter().map(|y| (y.year, y.state)).collect();
        assert_eq!(
            years,
            vec![
                (2025, YearState::Applied),
                (2026, YearState::Applied),
                (2027, YearState::WaitingSzse),
                (2028, YearState::PendingAdmin),
                (2029, YearState::Missing)
            ]
        );
        let y2026 = &all.years[1];
        assert_eq!(
            (y2026.revision, y2026.holiday_count, y2026.applied_us, y2026.notice_date),
            (Some(1), Some(19), Some(10), Some(d(2025, 12, 22)))
        );
        assert_eq!(
            (
                y2026.source.as_deref(),
                y2026.replaced_source.as_deref(),
                y2026.decided_by.as_deref()
            ),
            (Some("sse"), Some("file"), Some("auto"))
        );
        assert_eq!(all.years[2].provisional, vec![d(2027, 1, 1)]);
        assert!(
            all.years[0].notice_title.is_none() && all.years[0].replaced_source.is_none(),
            "empty texts are absent"
        );
        assert_eq!(
            (
                all.calendar_version,
                all.version_applied_us,
                all.as_of_us,
                all.sha256.clone()
            ),
            (3, 50, 60, snap.sha256.clone())
        );
        let pending: Vec<(i32, &str, Vec<NaiveDate>)> = all
            .pending
            .iter()
            .map(|p| (p.year, p.reason.as_str(), p.added.clone()))
            .collect();
        assert_eq!(
            pending,
            vec![
                (2027, REASON_WAITING_SZSE, vec![d(2027, 1, 1), d(2027, 2, 8)]),
                (2028, "szse_mismatch", vec![d(2028, 1, 3)])
            ]
        );
        assert_eq!(
            all.upcoming_holidays,
            vec![d(2027, 1, 1)],
            "nothing else after 2026-11-09"
        );
        // The recent scope: last year, this year, next year and the years with a pending version.
        let recent = s.status(&snap, today(), 60, StatusScope::Recent);
        assert_eq!(
            recent.years.iter().map(|y| y.year).collect::<Vec<_>>(),
            [2025, 2026, 2027, 2028]
        );
        // A pending version of an applied year: the year stays applied, the difference is listed.
        s.insert_revision(CalendarRevisionRow {
            reason: "adds_dates".into(),
            ..rev(
                2026,
                2,
                RevisionStatus::Pending,
                [h2026(), vec![d(2026, 12, 31)]].concat(),
                0,
                70,
            )
        });
        assert_eq!(s.year_state(2026), YearState::Applied);
        let p = s
            .status(&snap, today(), 80, StatusScope::All)
            .pending
            .into_iter()
            .find(|p| p.year == 2026)
            .unwrap();
        assert_eq!(
            (p.revision, p.added.clone(), p.removed.clone()),
            (2, vec![d(2026, 12, 31)], vec![])
        );
    }

    #[test]
    fn upcoming_closures_start_today_and_skip_weekends() {
        let mut s = CalendarState::default();
        s.insert_revision(rev(2026, 1, RevisionStatus::Applied, h2026(), 1, 10));
        s.insert_override(ov(1, ACTION_CREATE, d(2026, 11, 14), true, 2, 1));
        let snap = s.snapshot(d(2026, 10, 2), true, 2, 1);
        assert_eq!(
            upcoming(&snap, d(2026, 10, 2), 3),
            vec![d(2026, 10, 2), d(2026, 10, 5), d(2026, 10, 6)]
        );
        assert_eq!(
            upcoming(&snap, d(2026, 10, 8), 10),
            vec![d(2027, 1, 1)],
            "2026-11-14 is a Saturday"
        );
    }

    #[test]
    fn recent_status_keeps_within_the_k31_limits() {
        let mut s = CalendarState::default();
        for y in 2000..2030 {
            s.insert_revision(CalendarRevisionRow {
                reason: "szse_mismatch".into(),
                ..rev(y, 1, RevisionStatus::Pending, vec![d(y, 1, 3)], 0, i64::from(y))
            });
        }
        for i in 0..70 {
            s.insert_override(ov(i, ACTION_CREATE, d(2026, 7, 1), true, 1, i));
        }
        let snap = s.snapshot(today(), true, 1, 1);
        let recent = s.status(&snap, today(), 2, StatusScope::Recent);
        recent.validate().unwrap();
        assert_eq!(
            (recent.years.len(), recent.pending.len(), recent.overrides.len()),
            (MAX_STATUS_YEARS, MAX_STATUS_PENDING, MAX_STATUS_OVERRIDES)
        );
        assert_eq!(recent.years.last().map(|y| y.year), Some(2029), "the latest years stay");
        assert_eq!(recent.overrides.last().map(|o| o.id), Some(69));
        let all = s.status(&snap, today(), 2, StatusScope::All);
        assert_eq!((all.years.len(), all.pending.len(), all.overrides.len()), (30, 30, 70));
    }

    #[test]
    fn status_literals() {
        for st in [
            RevisionStatus::Pending,
            RevisionStatus::Applied,
            RevisionStatus::Rejected,
            RevisionStatus::Superseded,
        ] {
            assert_eq!(RevisionStatus::parse(st.as_str()), Some(st));
        }
        assert_eq!(RevisionStatus::parse("Applied"), None);
        assert_eq!(provisional_years(today(), true), vec![2026, 2027]);
        let a = CalendarState::default().snapshot(today(), true, 1, 1);
        let b = CalendarState::default().snapshot(today(), true, 2, 2);
        assert!(same_calendar(&a, &b), "the version and the time are not compared");
        assert!(!same_calendar(
            &a,
            &CalendarState::default().snapshot(today(), false, 1, 1)
        ));
    }
}
