//! Every announcement kunlun-system holds and where each stands; no input or output.
//!
//! - The journal's lines are applied in order ([`Book::apply`]); the book numbers the next
//!   announcement one above the highest seen.
//! - The state of an announcement at a time follows its rule and its end ([`Book::state`]).
//! - The set is what kunlun-dispatch holds: every lasting announcement in its window, and every
//!   tombstone (ended inside a window) until that window's end ([`Book::set_items`]).
//! - Instant announcements are taken once each when their start is reached
//!   ([`Book::take_due_flashes`]); one created while kunlun-system runs goes out at once when its
//!   start has come, one whose start passed while kunlun-system was down is not sent.
//! - Rates and idempotency: creations of the last hour, instant creations of the last second, the
//!   answers of `request_id`s for 15 minutes.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use chrono_tz::Tz;
use kunlun_common::announce::{
    AnnouncementDetail, AnnouncementView, AnnouncementWire, Audience, ItemState, RevisionRow, State, Window,
};
use serde_json::Value;

use super::journal::{CreateLine, EndLine, Line, RestartEndLine, Spec};

/// How long the answer of a `request_id` is given again.
pub const REPLAY_WINDOW_US: i64 = 15 * 60 * 1_000_000;
const HOUR_US: i64 = 3_600_000_000;
const SECOND_US: i64 = 1_000_000;
const DAY_US: i64 = 86_400_000_000;

/// The early end of an announcement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndMark {
    /// When.
    pub us: i64,
    /// Why: the operator's reason, or `restart`.
    pub reason: Option<String>,
    /// Who: `host:<operator>`; none for a restart.
    pub by: Option<String>,
}

/// One announcement.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    /// Number.
    pub id: u64,
    /// Current revision.
    pub rev: u32,
    /// What it is.
    pub spec: Spec,
    /// Creation time.
    pub created_us: i64,
    /// Creator: `host:<operator>`.
    pub created_by: String,
    /// The early end.
    pub ended: Option<EndMark>,
    /// Its changes.
    pub revisions: Vec<RevisionRow>,
    /// An instant one created while kunlun-system runs, not sent yet.
    pub flash_pending: bool,
}

impl Record {
    /// Whether its audience includes the trading sessions.
    pub fn for_clients(&self) -> bool {
        self.spec.audience.includes_clients()
    }

    /// Whether its audience includes the manager-app sessions.
    pub fn for_managers(&self) -> bool {
        self.spec.audience.includes_managers()
    }
}

/// The book.
#[derive(Debug)]
pub struct Book {
    tz: Tz,
    records: BTreeMap<u64, Record>,
    next_id: u64,
    replies: HashMap<String, (i64, Value)>,
    creates: VecDeque<i64>,
    flash_creates: VecDeque<i64>,
    flashed: HashSet<(u64, Option<String>)>,
}

impl Book {
    /// An empty book in `tz`.
    pub fn new(tz: Tz) -> Self {
        Self {
            tz,
            records: BTreeMap::new(),
            next_id: 1,
            replies: HashMap::new(),
            creates: VecDeque::new(),
            flash_creates: VecDeque::new(),
            flashed: HashSet::new(),
        }
    }

    /// The time zone of the rules.
    pub fn tz(&self) -> Tz {
        self.tz
    }

    /// Number of the next announcement.
    pub fn next_id(&self) -> u64 {
        self.next_id
    }

    /// One announcement.
    pub fn get(&self, id: u64) -> Option<&Record> {
        self.records.get(&id)
    }

    /// Every announcement, by number.
    pub fn records(&self) -> impl Iterator<Item = &Record> {
        self.records.values()
    }

    /// Applies one journal line; `live` marks a creation made now (not read back at start), whose
    /// instant announcement is still to be sent. An error is a line that does not fit the book.
    pub fn apply(&mut self, line: &Line, live: bool) -> Result<(), String> {
        match line {
            Line::Create(c) => self.apply_create(c, live),
            Line::End(e) => self.apply_end(e),
            Line::RestartEnd(r) => self.apply_restart_end(r),
        }
    }

    /// The announcement a creation line makes (`live`: made now, not read back at start).
    pub fn record_of(c: &CreateLine, live: bool) -> Record {
        Record {
            id: c.id,
            rev: 1,
            spec: c.spec.clone(),
            created_us: c.ts_us,
            created_by: c.operator.clone(),
            ended: None,
            revisions: vec![RevisionRow {
                rev: 1,
                op: "create".into(),
                ts_us: c.ts_us,
                by: Some(c.operator.clone()),
                reason: None,
                request_id: c.request_id.clone(),
            }],
            flash_pending: live && c.spec.schedule.is_flash() && !c.spec.schedule.is_daily(),
        }
    }

    fn apply_create(&mut self, c: &CreateLine, live: bool) -> Result<(), String> {
        if self.records.contains_key(&c.id) {
            return Err(format!("announcement {} is created twice", c.id));
        }
        if c.rev != 1 {
            return Err(format!("announcement {} is created with rev {}", c.id, c.rev));
        }
        self.records.insert(c.id, Self::record_of(c, live));
        self.next_id = self.next_id.max(c.id + 1);
        if let Some(rid) = &c.request_id {
            self.replies.insert(rid.clone(), (c.ts_us, c.reply.clone()));
        }
        if live {
            self.creates.push_back(c.ts_us);
            if c.spec.schedule.is_flash() {
                self.flash_creates.push_back(c.ts_us);
            }
        }
        Ok(())
    }

    fn apply_end(&mut self, e: &EndLine) -> Result<(), String> {
        let rec = self
            .records
            .get_mut(&e.id)
            .ok_or_else(|| format!("announcement {} is ended but was never created", e.id))?;
        if rec.ended.is_some() {
            return Err(format!("announcement {} is ended twice", e.id));
        }
        if e.rev != rec.rev + 1 {
            return Err(format!(
                "announcement {} ends with rev {} after rev {}",
                e.id, e.rev, rec.rev
            ));
        }
        rec.rev = e.rev;
        rec.ended = Some(EndMark {
            us: e.ts_us,
            reason: e.reason.clone(),
            by: Some(e.operator.clone()),
        });
        rec.flash_pending = false;
        rec.revisions.push(RevisionRow {
            rev: e.rev,
            op: "end".into(),
            ts_us: e.ts_us,
            by: Some(e.operator.clone()),
            reason: e.reason.clone(),
            request_id: e.request_id.clone(),
        });
        if let Some(rid) = &e.request_id {
            self.replies.insert(rid.clone(), (e.ts_us, e.reply.clone()));
        }
        Ok(())
    }

    fn apply_restart_end(&mut self, r: &RestartEndLine) -> Result<(), String> {
        for id in &r.ids {
            let rec = self
                .records
                .get_mut(id)
                .ok_or_else(|| format!("announcement {id} is ended at a restart but was never created"))?;
            if rec.ended.is_some() {
                return Err(format!("announcement {id} is ended twice"));
            }
            rec.rev += 1;
            rec.ended = Some(EndMark {
                us: r.ts_us,
                reason: Some("restart".into()),
                by: None,
            });
            rec.flash_pending = false;
            rec.revisions.push(RevisionRow {
                rev: rec.rev,
                op: "restart_end".into(),
                ts_us: r.ts_us,
                by: None,
                reason: Some("restart".into()),
                request_id: None,
            });
        }
        Ok(())
    }

    /// Where `rec` stands at `now`.
    pub fn state(&self, rec: &Record, now: i64) -> State {
        if rec.ended.is_some() {
            return State::Ended;
        }
        let s = &rec.spec.schedule;
        if s.is_flash() {
            if rec.flash_pending || s.next_start(self.tz, now).is_some() {
                return State::Scheduled;
            }
            return State::Expired;
        }
        if s.window_at(self.tz, now).is_some() {
            State::Active
        } else if s.next_start(self.tz, now).is_some() {
            State::Scheduled
        } else {
            State::Expired
        }
    }

    /// The view of `rec` at `now`.
    pub fn view(&self, rec: &Record, now: i64) -> AnnouncementView {
        let s = &rec.spec.schedule;
        let window = match &rec.ended {
            Some(end) => s.window_at(self.tz, end.us).or_else(|| s.shown_window(self.tz, end.us)),
            None => s.shown_window(self.tz, now),
        };
        AnnouncementView {
            id: rec.id,
            rev: rec.rev,
            state: self.state(rec, now),
            flash: s.is_flash(),
            code: rec.spec.code,
            slug: rec.spec.slug.clone(),
            category: rec.spec.category,
            severity: rec.spec.severity,
            audience: rec.spec.audience,
            params: rec.spec.params.clone(),
            texts: rec.spec.texts.clone(),
            schedule: s.clone(),
            window,
            until_restart: rec.spec.until_restart,
            created_us: rec.created_us,
            created_by: rec.created_by.clone(),
            ended_us: rec.ended.as_ref().map(|e| e.us),
            end_reason: rec.ended.as_ref().and_then(|e| e.reason.clone()),
            ended_by: rec.ended.as_ref().and_then(|e| e.by.clone()),
        }
    }

    /// One announcement with its changes.
    pub fn detail(&self, id: u64, now: i64) -> Option<AnnouncementDetail> {
        self.records.get(&id).map(|r| AnnouncementDetail {
            view: self.view(r, now),
            revisions: r.revisions.clone(),
        })
    }

    /// The views at `now`: every one kept with `all`, else the scheduled and active ones; by
    /// number.
    pub fn list(&self, now: i64, all: bool) -> Vec<AnnouncementView> {
        self.records
            .values()
            .map(|r| self.view(r, now))
            .filter(|v| all || v.state.is_live())
            .collect()
    }

    /// Scheduled and active announcements at `now`.
    pub fn live_count(&self, now: i64) -> usize {
        self.records.values().filter(|r| self.state(r, now).is_live()).count()
    }

    /// The wire form of `rec` in `window`.
    pub fn wire(rec: &Record, window: &Window, state: ItemState) -> AnnouncementWire {
        let ms = |us: i64| us.div_euclid(1_000);
        AnnouncementWire {
            v: kunlun_common::announce::wire::WIRE_VERSION,
            id: rec.id,
            rev: rec.rev,
            occ: window.occ.clone(),
            state,
            flash: rec.spec.schedule.is_flash(),
            code: rec.spec.code,
            slug: rec.spec.slug.clone(),
            cat: rec.spec.category,
            sev: rec.spec.severity,
            start_ms: Some(ms(window.start_us)),
            end_ms: window.end_us.map(ms),
            params: rec.spec.params.clone(),
            texts: rec.spec.texts.clone(),
        }
    }

    /// The set at `now` for the sessions `audience` takes (clients for kunlun-dispatch, managers
    /// for the manager-app events): every lasting announcement in its window (`active`) and every
    /// tombstone of a window it ended in, until that window's end (`ended`); by start, then
    /// number.
    pub fn set_items(&self, now: i64, takes: fn(Audience) -> bool) -> Vec<AnnouncementWire> {
        let mut out: Vec<AnnouncementWire> = Vec::new();
        for rec in self
            .records
            .values()
            .filter(|r| takes(r.spec.audience) && !r.spec.schedule.is_flash())
        {
            let s = &rec.spec.schedule;
            match &rec.ended {
                None => {
                    if let Some(w) = s.window_at(self.tz, now) {
                        out.push(Self::wire(rec, &w, ItemState::Active));
                    }
                }
                Some(end) => {
                    if let Some(w) = s
                        .window_at(self.tz, end.us)
                        .filter(|w| w.start_us <= now && w.end_us.is_some_and(|e| now < e))
                    {
                        out.push(Self::wire(rec, &w, ItemState::Ended));
                    }
                }
            }
        }
        out.sort_by_key(|w| (w.start_ms, w.id));
        out
    }

    /// The instant announcements due in `(after, now]`, each once: a creation of this run whose
    /// start has come, and every start of a rule in that span. Returned with their record and the
    /// instant.
    pub fn take_due_flashes(&mut self, after: i64, now: i64) -> Vec<(Record, Window)> {
        let mut due: Vec<(Record, Window)> = Vec::new();
        let tz = self.tz;
        for rec in self
            .records
            .values_mut()
            .filter(|r| r.ended.is_none() && r.spec.schedule.is_flash())
        {
            let s = rec.spec.schedule.clone();
            let mut windows: Vec<Window> = Vec::new();
            if rec.flash_pending {
                if let kunlun_common::announce::Schedule::Once { start_us, .. } = s {
                    if start_us <= now {
                        windows.push(Window {
                            start_us,
                            end_us: None,
                            occ: None,
                        });
                        rec.flash_pending = false;
                    }
                }
            }
            windows.extend(s.starts_between(tz, after, now));
            for w in windows {
                if self.flashed.insert((rec.id, w.occ.clone())) {
                    due.push((rec.clone(), w));
                }
            }
        }
        due
    }

    /// The announcements with `until_restart` that a start ends: not ended and not over at
    /// `now`.
    pub fn restart_candidates(&self, now: i64) -> Vec<u64> {
        self.records
            .values()
            .filter(|r| r.spec.until_restart && self.state(r, now).is_live())
            .map(|r| r.id)
            .collect()
    }

    /// The announcements ended or over for more than `keep_days` at `now`, except the newest one
    /// (so numbers are never reused).
    pub fn compactable(&self, now: i64, keep_days: u32) -> BTreeSet<u64> {
        let cutoff = now - i64::from(keep_days) * DAY_US;
        let newest = self.records.keys().next_back().copied();
        self.records
            .values()
            .filter(|r| Some(r.id) != newest)
            .filter(|r| {
                let done = match &r.ended {
                    Some(e) => Some(e.us),
                    None if self.state(r, now) == State::Expired => r.spec.schedule.final_us(self.tz),
                    None => None,
                };
                done.is_some_and(|d| d < cutoff)
            })
            .map(|r| r.id)
            .collect()
    }

    /// Forgets the announcements in `ids` (after a compaction of the journal).
    pub fn forget(&mut self, ids: &BTreeSet<u64>) {
        self.records.retain(|id, _| !ids.contains(id));
    }

    /// The answer of `request_id` if it was given within [`REPLAY_WINDOW_US`] of `now`.
    pub fn replay(&self, request_id: &str, now: i64) -> Option<Value> {
        self.replies
            .get(request_id)
            .filter(|(at, _)| now - at <= REPLAY_WINDOW_US)
            .map(|(_, v)| v.clone())
    }

    /// Keeps the full answer of `request_id` (with its delivery) for a repeat.
    pub fn remember(&mut self, request_id: &str, at: i64, reply: Value) {
        self.replies.insert(request_id.to_string(), (at, reply));
        self.replies.retain(|_, (t, _)| at - *t <= REPLAY_WINDOW_US);
    }

    /// Creations within the hour before `now`, and the wait until one leaves the hour.
    pub fn creates_in_hour(&mut self, now: i64) -> (usize, i64) {
        while self.creates.front().is_some_and(|t| now - t >= HOUR_US) {
            self.creates.pop_front();
        }
        (
            self.creates.len(),
            self.creates.front().map_or(0, |t| t + HOUR_US - now),
        )
    }

    /// Instant creations within the second before `now`, and the wait until one leaves it.
    pub fn flashes_in_second(&mut self, now: i64) -> (usize, i64) {
        while self.flash_creates.front().is_some_and(|t| now - t >= SECOND_US) {
            self.flash_creates.pop_front();
        }
        (
            self.flash_creates.len(),
            self.flash_creates.front().map_or(0, |t| t + SECOND_US - now),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::announce::{Category, Days, Schedule, Severity, Texts};

    use crate::announce::journal::LINE_VERSION;

    const SH: Tz = chrono_tz::Asia::Shanghai;
    const MIN: i64 = 60_000_000;
    /// 08:00 in Shanghai.
    const T0: i64 = 1_794_960_000_000_000;

    fn spec(schedule: Schedule, audience: Audience, until_restart: bool) -> Spec {
        Spec {
            code: 1001,
            slug: "maintenance_upgrade".into(),
            category: Category::Maintenance,
            severity: Severity::Warning,
            audience,
            params: [("minutes".to_string(), "5".to_string())].into(),
            texts: Texts::new("系统维护升级中，预计 5 分钟后恢复。", "back in about 5 minutes"),
            schedule,
            until_restart,
        }
    }

    fn create(id: u64, at: i64, spec: Spec, rid: Option<&str>) -> Line {
        Line::Create(Box::new(CreateLine {
            v: LINE_VERSION,
            id,
            rev: 1,
            ts_us: at,
            operator: "host:ops".into(),
            peer_ip: None,
            request_id: rid.map(Into::into),
            spec,
            reply: serde_json::json!({"id": id}),
        }))
    }

    fn end(id: u64, rev: u32, at: i64) -> Line {
        Line::End(Box::new(EndLine {
            v: LINE_VERSION,
            id,
            rev,
            ts_us: at,
            operator: "host:ops".into(),
            peer_ip: None,
            request_id: None,
            reason: Some("done".into()),
            reply: Value::Null,
        }))
    }

    fn once(start: i64, minutes: i64) -> Schedule {
        Schedule::Once {
            start_us: start,
            end_us: Some(start + minutes * MIN),
        }
    }

    #[test]
    fn states_follow_the_window_and_the_end() {
        let mut b = Book::new(SH);
        b.apply(
            &create(1, T0, spec(once(T0 + 10 * MIN, 5), Audience::All, false), Some("r-1")),
            true,
        )
        .unwrap();
        assert_eq!(b.next_id(), 2);
        let r = b.get(1).unwrap().clone();
        assert_eq!(b.state(&r, T0), State::Scheduled);
        assert_eq!(b.state(&r, T0 + 10 * MIN), State::Active);
        assert_eq!(b.state(&r, T0 + 15 * MIN), State::Expired);
        assert_eq!(b.live_count(T0), 1);
        b.apply(&end(1, 2, T0 + 12 * MIN), false).unwrap();
        let r = b.get(1).unwrap().clone();
        assert_eq!((b.state(&r, T0 + 12 * MIN), r.rev), (State::Ended, 2));
        let v = b.view(&r, T0 + 20 * MIN);
        assert_eq!(
            (v.ended_us, v.end_reason.as_deref(), v.window.map(|w| w.start_us)),
            (Some(T0 + 12 * MIN), Some("done"), Some(T0 + 10 * MIN))
        );
        assert_eq!(
            b.detail(1, T0)
                .unwrap()
                .revisions
                .iter()
                .map(|r| r.op.as_str())
                .collect::<Vec<_>>(),
            ["create", "end"]
        );
        // Lines that do not fit.
        assert!(b.apply(&end(1, 3, T0), false).is_err(), "ended twice");
        assert!(b.apply(&end(9, 2, T0), false).is_err(), "never created");
        assert!(
            b.apply(&create(1, T0, spec(once(T0, 5), Audience::All, false), None), false)
                .is_err(),
            "created twice"
        );
        // Replays within 15 minutes only.
        assert_eq!(b.replay("r-1", T0 + 15 * MIN), Some(serde_json::json!({"id": 1})));
        assert_eq!(b.replay("r-1", T0 + 16 * MIN), None);
    }

    #[test]
    fn the_set_holds_windows_and_tombstones_until_the_original_end() {
        let mut b = Book::new(SH);
        b.apply(&create(1, T0, spec(once(T0, 30), Audience::All, false), None), true)
            .unwrap();
        b.apply(
            &create(2, T0, spec(once(T0, 10), Audience::Managers, false), None),
            true,
        )
        .unwrap();
        b.apply(
            &create(3, T0, spec(once(T0 + 60 * MIN, 10), Audience::Clients, false), None),
            true,
        )
        .unwrap();
        let keys = |items: Vec<AnnouncementWire>| items.into_iter().map(|w| (w.id, w.rev, w.state)).collect::<Vec<_>>();
        assert_eq!(
            keys(b.set_items(T0, Audience::includes_clients)),
            [(1, 1, ItemState::Active)],
            "managers only and scheduled ones stay out"
        );
        assert_eq!(
            keys(b.set_items(T0, Audience::includes_managers)),
            [(1, 1, ItemState::Active), (2, 1, ItemState::Active)]
        );
        // Ended early: a tombstone one rev higher until the original end.
        b.apply(&end(1, 2, T0 + 5 * MIN), false).unwrap();
        assert_eq!(
            keys(b.set_items(T0 + 5 * MIN, Audience::includes_clients)),
            [(1, 2, ItemState::Ended)]
        );
        let tomb = b.set_items(T0 + 29 * MIN, Audience::includes_clients).remove(0);
        assert_eq!(
            (tomb.start_ms, tomb.end_ms),
            (Some(T0 / 1_000), Some((T0 + 30 * MIN) / 1_000))
        );
        assert!(
            b.set_items(T0 + 30 * MIN, Audience::includes_clients).is_empty(),
            "gone at the original end"
        );
        // Ended before its window: no tombstone ever.
        b.apply(&end(3, 2, T0 + 5 * MIN), false).unwrap();
        assert!(b.set_items(T0 + 61 * MIN, Audience::includes_clients).is_empty());
        assert_eq!(b.list(T0 + 61 * MIN, false).len(), 0);
        assert_eq!(b.list(T0 + 61 * MIN, true).len(), 3);
    }

    #[test]
    fn instant_announcements_go_once_and_not_after_a_restart() {
        let mut b = Book::new(SH);
        let flash = Schedule::Once {
            start_us: T0,
            end_us: None,
        };
        b.apply(&create(1, T0, spec(flash.clone(), Audience::All, false), None), true)
            .unwrap();
        let r = b.get(1).unwrap().clone();
        assert_eq!(b.state(&r, T0), State::Scheduled, "not sent yet");
        // The run's own creation goes even though its start is not after the last check.
        let due = b.take_due_flashes(T0, T0);
        assert_eq!(
            due.iter().map(|(r, w)| (r.id, w.start_us)).collect::<Vec<_>>(),
            [(1, T0)]
        );
        assert!(b.take_due_flashes(T0, T0 + MIN).is_empty(), "once");
        assert_eq!(b.state(b.get(1).unwrap(), T0 + MIN), State::Expired);
        assert!(
            b.set_items(T0, Audience::includes_clients).is_empty(),
            "never in the set"
        );
        // Read back at start: a passed one is not sent, a future one is at its start.
        let mut again = Book::new(SH);
        again
            .apply(&create(1, T0, spec(flash, Audience::All, false), None), false)
            .unwrap();
        again
            .apply(
                &create(
                    2,
                    T0,
                    spec(
                        Schedule::Once {
                            start_us: T0 + 10 * MIN,
                            end_us: None,
                        },
                        Audience::All,
                        false,
                    ),
                    None,
                ),
                false,
            )
            .unwrap();
        assert!(again.take_due_flashes(T0 + MIN, T0 + 2 * MIN).is_empty());
        assert_eq!(again.take_due_flashes(T0 + 2 * MIN, T0 + 10 * MIN).len(), 1);
        // A daily instant one: once per date.
        let daily = Schedule::Daily {
            at: "09:00".into(),
            minutes: 0,
            from: "2026-11-18".into(),
            to: "2026-11-20".into(),
            days: Days::All,
        };
        again
            .apply(&create(3, T0, spec(daily, Audience::All, false), None), false)
            .unwrap();
        let due = again.take_due_flashes(T0, T0 + 2 * 24 * 60 * MIN);
        assert_eq!(
            due.iter().filter_map(|(_, w)| w.occ.clone()).collect::<Vec<_>>(),
            ["2026-11-18", "2026-11-19"]
        );
    }

    #[test]
    fn restarts_end_until_restart_ones_and_old_ones_are_compacted() {
        let mut b = Book::new(SH);
        b.apply(&create(1, T0, spec(once(T0, 30), Audience::All, true), None), false)
            .unwrap();
        b.apply(&create(2, T0, spec(once(T0, 30), Audience::All, false), None), false)
            .unwrap();
        b.apply(
            &create(3, T0, spec(once(T0 + 60 * MIN, 30), Audience::All, true), None),
            false,
        )
        .unwrap();
        b.apply(
            &create(4, T0 - 2 * MIN, spec(once(T0 - 2 * MIN, 1), Audience::All, true), None),
            false,
        )
        .unwrap();
        assert_eq!(b.restart_candidates(T0 + MIN), [1, 3], "live ones only");
        b.apply(
            &Line::RestartEnd(RestartEndLine {
                v: LINE_VERSION,
                ids: vec![1, 3],
                ts_us: T0 + MIN,
            }),
            false,
        )
        .unwrap();
        let r = b.get(1).unwrap();
        assert_eq!(
            (r.rev, r.ended.as_ref().and_then(|e| e.reason.clone())),
            (2, Some("restart".to_string()))
        );
        assert_eq!(
            b.set_items(T0 + MIN, Audience::includes_clients)
                .iter()
                .map(|w| (w.id, w.state))
                .collect::<Vec<_>>(),
            [(1, ItemState::Ended), (2, ItemState::Active)]
        );
        // Thirty days on: everything over is compacted but the newest.
        let later = T0 + 31 * DAY_US;
        assert_eq!(b.compactable(later, 30), [1, 2, 3].into_iter().collect());
        assert!(b.compactable(T0 + 2 * DAY_US, 30).is_empty());
        b.forget(&[1, 2].into_iter().collect());
        assert_eq!(b.records().map(|r| r.id).collect::<Vec<_>>(), [3, 4]);
        assert_eq!(b.next_id(), 5);
    }

    #[test]
    fn rates_count_the_last_hour_and_second() {
        let mut b = Book::new(SH);
        for i in 0..3 {
            b.apply(
                &create(
                    i + 1,
                    T0 + i as i64 * 1_000,
                    spec(once(T0, 5), Audience::All, false),
                    None,
                ),
                true,
            )
            .unwrap();
        }
        assert_eq!(b.creates_in_hour(T0 + 10_000).0, 3);
        let (n, wait) = b.creates_in_hour(T0 + 60 * MIN);
        assert_eq!((n, wait), (2, 1_000));
        b.apply(
            &create(
                9,
                T0,
                spec(
                    Schedule::Once {
                        start_us: T0,
                        end_us: None,
                    },
                    Audience::All,
                    false,
                ),
                None,
            ),
            true,
        )
        .unwrap();
        assert_eq!(b.flashes_in_second(T0 + 500_000), (1, 500_000));
        assert_eq!(b.flashes_in_second(T0 + 1_000_000).0, 0);
    }
}
