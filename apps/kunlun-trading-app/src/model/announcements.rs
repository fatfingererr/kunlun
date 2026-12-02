//! System announcements (系统公告) as the window holds them: texts kunlun-system sends to every
//! session as notification kind 8, such as a maintenance notice before a restart
//! ([`kunlun_client::announce`]).
//!
//! An announcement is kept by its key `(id, occ)` ([`Key`]; `occ` is the date of one day of a
//! daily announcement). What arrives is told apart by what is held ([`Announcements::on_wire`],
//! [`Change`]):
//!
//! | Arrives | Held | Change | Listed |
//! |---|---|---|---|
//! | `active` | nothing | `New` | yes |
//! | `active` | a lower `rev` | `Updated`: it replaces the held one | yes |
//! | `active` or `ended` | the same or a higher `rev`, or an end | `Duplicate`: a repeat, as after a reconnect | no |
//! | `ended` | `active` with a lower `rev` | `Ended`: held as ended until its end | yes |
//! | `ended` | nothing | `Ignored`: it ended before this window saw it | no |
//! | instant | nothing under its key | `New` | yes |
//! | instant | the same key | `Duplicate` (`Updated` for a higher `rev`) | no (yes) |
//!
//! A lasting announcement is in effect ([`in_effect`]) from its arrival, the server sending it once
//! its window opened, until its `end_ms` on this computer's clock, unless it ended early. An instant
//! one has no end, so it is never in effect: it is held, the latest [`FLASHES_KEPT`] of them, until
//! the session's announcements are forgotten. The banners ([`Announcements::banners`]) are the
//! announcements of `warning` and above not closed: the lasting ones while in effect, the instant
//! ones until closed; critical ones first, then the newest. Closing one
//! ([`Announcements::dismiss`]) holds for its revision as long as the App runs, a logout included;
//! a later revision shows again. A maintenance notice ([`is_maintenance`]: category `maintenance`,
//! `warning` and above) in effect, so a lasting one, is what the status bar names while not logged
//! in and what the login screen shows ([`Announcements::maintenance`]).
//!
//! [`Announcements::clear`], at a login and a logout like the notifications, forgets what the
//! session received, the instant announcements and their banners included (the server never sends
//! an instant one again), but keeps the latest maintenance notice, so the login screen still shows
//! it while it lasts; its end, also the tombstone a later login brings for an announcement no
//! longer held, forgets it. Nothing is written to disk.

use std::cmp::Reverse;
use std::collections::{BTreeMap, VecDeque};

use kunlun_client::{Announcement, AnnouncementCategory};

/// What an announcement is kept by: its number and, for a daily one, the date of its occurrence.
pub type Key = (u64, Option<String>);

/// Instant announcements held, to tell a repeat and for their banners; the oldest goes first.
pub const FLASHES_KEPT: usize = 64;

/// What an announcement that arrived did to those held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// First seen
    New,
    /// A later revision of one held, which it replaced
    Updated,
    /// The early end of one held
    Ended,
    /// One held, or an end already known
    Duplicate,
    /// The end of one not held
    Ignored,
}

impl Change {
    /// Whether the notifications list it.
    pub fn listed(self) -> bool {
        matches!(self, Change::New | Change::Updated | Change::Ended)
    }
}

/// `us` (unix microseconds) in milliseconds, the unit of an announcement's window.
pub fn ms_of(us: u64) -> i64 {
    i64::try_from(us / 1_000).unwrap_or(i64::MAX)
}

/// Whether `a` says the system is or will be under maintenance: category `maintenance`, `warning`
/// and above (`maintenance_done` is `info`).
pub fn is_maintenance(a: &Announcement) -> bool {
    a.cat == AnnouncementCategory::Maintenance && a.sev.is_banner()
}

/// Whether `a` is in effect at `now_ms`: lasting, not ended early and before its end. Its start is
/// not compared: the server sends it once its window opened, whatever this computer's clock says.
pub fn in_effect(a: &Announcement, now_ms: i64) -> bool {
    !a.is_ended() && !a.is_flash() && a.end_ms.is_some_and(|end| now_ms < end)
}

/// The lasting and instant announcements of the session, the latest maintenance notice and the
/// banners closed.
#[derive(Debug, Default)]
pub struct Announcements {
    /// Lasting announcements by key, ended ones until their end
    items: BTreeMap<Key, Announcement>,
    /// Instant announcements of the session, oldest first, at most [`FLASHES_KEPT`]
    flashes: VecDeque<Announcement>,
    /// The newest maintenance notice in effect when an announcement last arrived, kept by
    /// [`Announcements::clear`]
    last_maintenance: Option<Announcement>,
    /// Banners closed: the revision closed and the end of the announcement
    dismissed: BTreeMap<Key, (u32, Option<i64>)>,
}

impl Announcements {
    /// Takes an announcement that arrived at `now_ms`; returns what it changed. Announcements whose
    /// end passed are forgotten first.
    pub fn on_wire(&mut self, a: Announcement, now_ms: i64) -> Change {
        self.prune(now_ms);
        if a.is_flash() {
            return self.on_flash(a);
        }
        let key = a.key();
        let change = match self.items.get(&key) {
            None if a.is_ended() => Change::Ignored,
            None => Change::New,
            Some(held) if held.is_ended() || !a.supersedes(held) => Change::Duplicate,
            Some(_) if a.is_ended() => Change::Ended,
            Some(_) => Change::Updated,
        };
        if change == Change::Duplicate {
            return change;
        }
        // The notice kept gives way to what arrived for it: a revision, a repeat after a logout, an
        // end, also the end of one no longer held.
        if self
            .last_maintenance
            .as_ref()
            .is_some_and(|m| m.key() == key && a.rev >= m.rev)
        {
            self.last_maintenance = None;
        }
        if change != Change::Ignored {
            self.items.insert(key, a);
        }
        if let Some(latest) = self.held_maintenance(now_ms) {
            self.last_maintenance = Some(latest.clone());
        }
        change
    }

    /// Takes an instant announcement: held unless one of its key is, which a higher revision
    /// replaces.
    fn on_flash(&mut self, a: Announcement) -> Change {
        if let Some(held) = self.flashes.iter_mut().find(|f| f.key() == a.key()) {
            if !a.supersedes(held) {
                return Change::Duplicate;
            }
            *held = a;
            return Change::Updated;
        }
        if self.flashes.len() == FLASHES_KEPT {
            self.flashes.pop_front();
        }
        self.flashes.push_back(a);
        Change::New
    }

    /// The newest maintenance notice held that is in effect at `now_ms`.
    fn held_maintenance(&self, now_ms: i64) -> Option<&Announcement> {
        self.items
            .values()
            .filter(|a| is_maintenance(a) && in_effect(a, now_ms))
            .max_by_key(|a| (a.start_ms, a.id))
    }

    /// Forgets the announcements, closed banners and maintenance notice whose end passed at
    /// `now_ms`, and the closed banners of instant announcements no longer held.
    fn prune(&mut self, now_ms: i64) {
        let lasts = |end: Option<i64>| end.is_none_or(|e| now_ms < e);
        self.items.retain(|_, a| lasts(a.end_ms));
        let flashes = &self.flashes;
        self.dismissed.retain(|key, (_, end)| match end {
            Some(e) => now_ms < *e,
            None => flashes.iter().any(|f| f.key() == *key),
        });
        if self.last_maintenance.as_ref().is_some_and(|m| !in_effect(m, now_ms)) {
            self.last_maintenance = None;
        }
    }

    /// The lasting announcement held under `key`, ended ones included.
    #[cfg(test)]
    pub fn get(&self, key: &Key) -> Option<&Announcement> {
        self.items.get(key)
    }

    /// Closes the banner of the announcement, lasting or instant, held under `key` at its current
    /// revision; returns whether one is held.
    pub fn dismiss(&mut self, key: &Key) -> bool {
        let held = self
            .items
            .get(key)
            .or_else(|| self.flashes.iter().find(|f| f.key() == *key));
        let Some(a) = held else {
            return false;
        };
        self.dismissed.insert(key.clone(), (a.rev, a.end_ms));
        true
    }

    /// Whether the banner of `a` was closed at its revision or a later one.
    pub fn is_dismissed(&self, a: &Announcement) -> bool {
        self.dismissed.get(&a.key()).is_some_and(|(rev, _)| *rev >= a.rev)
    }

    /// The banners at `now_ms`: the announcements of `warning` and above not closed, the lasting
    /// ones while in effect, the instant ones held; critical ones first, then the newest.
    pub fn banners(&self, now_ms: i64) -> Vec<&Announcement> {
        let mut shown: Vec<&Announcement> = self
            .items
            .values()
            .filter(|a| in_effect(a, now_ms))
            .chain(self.flashes.iter())
            .filter(|a| a.sev.is_banner() && !self.is_dismissed(a))
            .collect();
        shown.sort_by_key(|a| (Reverse(a.sev.rank()), Reverse(a.start_ms), Reverse(a.id)));
        shown
    }

    /// The maintenance notice in effect at `now_ms`: the newest one held, else the latest one kept
    /// from before the last [`Announcements::clear`]; closing its banner does not hide it here.
    pub fn maintenance(&self, now_ms: i64) -> Option<&Announcement> {
        self.held_maintenance(now_ms)
            .or_else(|| self.last_maintenance.as_ref().filter(|m| in_effect(m, now_ms)))
    }

    /// Forgets what the session received (a login, a logout), the instant announcements with their
    /// banners included; the latest maintenance notice and the closed banners of lasting
    /// announcements stay.
    pub fn clear(&mut self) {
        self.items.clear();
        self.flashes.clear();
        self.dismissed.retain(|_, (_, end)| end.is_some());
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;

    use kunlun_client::{
        AnnouncementSeverity, AnnouncementState, AnnouncementTexts, AnnouncementWire, Lang, Notification,
    };

    use super::*;

    /// 2026-11-18 16:20:00 in Shanghai, in UTC milliseconds.
    pub(crate) const START_MS: i64 = 1_794_990_000_000;
    /// Five minutes in milliseconds.
    pub(crate) const FIVE_MINUTES_MS: i64 = 300_000;
    /// The zh-CN text of A1001 with five minutes.
    pub(crate) const UPGRADE_ZH: &str = "系统维护升级中，预计 5 分钟后恢复。";
    /// Its English text.
    pub(crate) const UPGRADE_EN: &str = "System maintenance and upgrade in progress; expected back in about 5 minutes.";

    /// A1001 `maintenance_upgrade` number `id`, `warning`, from `start_ms` for five minutes, in both
    /// languages.
    pub(crate) fn upgrade(id: u64, start_ms: i64) -> Announcement {
        Announcement {
            wire: AnnouncementWire {
                v: 1,
                id,
                rev: 1,
                occ: None,
                state: AnnouncementState::Active,
                flash: false,
                code: 1001,
                slug: "maintenance_upgrade".into(),
                cat: AnnouncementCategory::Maintenance,
                sev: AnnouncementSeverity::Warning,
                start_ms: Some(start_ms),
                end_ms: Some(start_ms + FIVE_MINUTES_MS),
                params: BTreeMap::from([("minutes".to_string(), "5".to_string())]),
                texts: AnnouncementTexts::new(UPGRADE_ZH, UPGRADE_EN),
            },
        }
    }

    /// A9000 `custom` number `id` of `sev` from `start_ms`, lasting `minutes` (0: instant), with
    /// the texts given.
    pub(crate) fn custom(
        id: u64,
        sev: AnnouncementSeverity,
        start_ms: i64,
        minutes: i64,
        zh: Option<&str>,
        en: Option<&str>,
    ) -> Announcement {
        let mut a = upgrade(id, start_ms);
        a.wire.code = 9000;
        a.wire.slug = "custom".into();
        a.wire.cat = AnnouncementCategory::General;
        a.wire.sev = sev;
        a.wire.flash = minutes == 0;
        a.wire.end_ms = (minutes > 0).then(|| start_ms + minutes * 60_000);
        a.wire.params.clear();
        a.wire.texts = AnnouncementTexts {
            zh_cn: zh.map(str::to_string),
            en: en.map(str::to_string),
        };
        a
    }

    /// `a` changed by `change`.
    pub(crate) fn with(a: &Announcement, change: impl FnOnce(&mut AnnouncementWire)) -> Announcement {
        let mut out = a.clone();
        change(&mut out.wire);
        out
    }

    /// The tombstone of `a`: one revision more, `ended`, its window kept.
    pub(crate) fn ended(a: &Announcement) -> Announcement {
        with(a, |w| {
            w.rev += 1;
            w.state = AnnouncementState::Ended;
        })
    }

    /// `a` as kunlun-dispatch sends it: notification kind 8.
    pub(crate) fn notification(a: &Announcement) -> Notification {
        a.wire.to_notification(a.start_ms.unwrap_or(1)).unwrap()
    }

    fn keys(shown: &[&Announcement]) -> Vec<u64> {
        shown.iter().map(|a| a.id).collect()
    }

    const NOW: i64 = START_MS + 60_000;

    #[test]
    fn a_repeat_is_dropped_and_a_later_revision_replaces_the_one_held() {
        let mut ann = Announcements::default();
        let a = upgrade(17, START_MS);
        assert_eq!(ann.on_wire(a.clone(), NOW), Change::New);
        assert_eq!(
            ann.on_wire(a.clone(), NOW),
            Change::Duplicate,
            "the same revision again, as after a reconnect"
        );
        let changed = with(&a, |w| {
            w.rev = 2;
            w.texts = AnnouncementTexts::new("系统维护升级中，预计 10 分钟后恢复。", "Back in about 10 minutes.");
        });
        assert_eq!(ann.on_wire(changed.clone(), NOW), Change::Updated);
        assert_eq!(
            ann.get(&(17, None)).map(|h| h.text(Lang::ZhCn)),
            Some("系统维护升级中，预计 10 分钟后恢复。")
        );
        assert_eq!(
            ann.on_wire(a.clone(), NOW),
            Change::Duplicate,
            "an older revision changes nothing"
        );
        assert!([Change::New, Change::Updated, Change::Ended].iter().all(|c| c.listed()));
        assert!(![Change::Duplicate, Change::Ignored].iter().any(|c| c.listed()));
        // Each day of a daily announcement is one of its own.
        let day = |occ: &str| with(&a, |w| w.occ = Some(occ.into()));
        assert_eq!(ann.on_wire(day("2026-11-18"), NOW), Change::New);
        assert_eq!(ann.on_wire(day("2026-11-19"), NOW), Change::New);
        assert_eq!(ann.on_wire(day("2026-11-18"), NOW), Change::Duplicate);
    }

    #[test]
    fn a_tombstone_ends_the_one_held_and_is_ignored_otherwise() {
        let mut ann = Announcements::default();
        let a = upgrade(17, START_MS);
        ann.on_wire(a.clone(), NOW);
        assert_eq!(keys(&ann.banners(NOW)), [17]);
        assert_eq!(ann.on_wire(ended(&a), NOW), Change::Ended);
        assert!(ann.banners(NOW).is_empty() && ann.maintenance(NOW).is_none());
        assert!(
            ann.get(&(17, None)).is_some_and(|h| h.is_ended()),
            "held as ended until its end"
        );
        // Sent again at a later login: known already.
        assert_eq!(ann.on_wire(ended(&a), NOW), Change::Duplicate);
        assert_eq!(ann.on_wire(a.clone(), NOW), Change::Duplicate, "an end is final");
        // The end of one never held: nothing to take down, nothing listed.
        assert_eq!(ann.on_wire(ended(&upgrade(18, START_MS)), NOW), Change::Ignored);
        assert!(ann.get(&(18, None)).is_none());
    }

    #[test]
    fn an_instant_warning_shows_a_banner_until_it_is_closed() {
        let mut ann = Announcements::default();
        let flash = custom(
            30,
            AnnouncementSeverity::Warning,
            START_MS,
            0,
            Some("五分钟后收盘。"),
            None,
        );
        assert_eq!(ann.on_wire(flash.clone(), NOW), Change::New);
        assert!(
            !in_effect(&flash, NOW) && ann.get(&(30, None)).is_none(),
            "no end, so never in effect"
        );
        assert_eq!(keys(&ann.banners(NOW)), [30]);
        assert_eq!(
            keys(&ann.banners(NOW + 7 * 24 * 3_600_000)),
            [30],
            "no end of its own: shown until closed"
        );
        // Sent again: no row, still one banner.
        assert_eq!(ann.on_wire(flash.clone(), NOW), Change::Duplicate);
        assert_eq!(keys(&ann.banners(NOW)), [30]);
        // Among the lasting ones by severity, then the newest.
        ann.on_wire(upgrade(17, START_MS - 1_000), NOW);
        ann.on_wire(
            custom(
                31,
                AnnouncementSeverity::Critical,
                START_MS - 2_000,
                0,
                None,
                Some("Closing in one minute."),
            ),
            NOW,
        );
        assert_eq!(keys(&ann.banners(NOW)), [31, 30, 17]);
        // Closed, it stays closed when it is sent again.
        assert!(ann.dismiss(&(30, None)));
        assert_eq!(keys(&ann.banners(NOW)), [31, 17]);
        assert_eq!(ann.on_wire(flash.clone(), NOW), Change::Duplicate);
        assert_eq!(keys(&ann.banners(NOW)), [31, 17]);
        // A logout forgets the instant ones with their banners; the server never sends them again.
        ann.clear();
        assert!(ann.banners(NOW).is_empty() && ann.dismissed.is_empty());
    }

    #[test]
    fn an_instant_info_is_listed_only_and_no_instant_one_is_a_maintenance_notice() {
        let mut ann = Announcements::default();
        assert_eq!(
            ann.on_wire(
                custom(
                    30,
                    AnnouncementSeverity::Info,
                    START_MS,
                    0,
                    Some("今日提前收盘。"),
                    None
                ),
                NOW
            ),
            Change::New
        );
        assert!(ann.banners(NOW).is_empty(), "info: listed only");
        // An instant maintenance warning shows its banner but is no maintenance in effect.
        let restart = with(&upgrade(31, START_MS), |w| {
            w.flash = true;
            w.end_ms = None;
        });
        assert_eq!(ann.on_wire(restart, NOW), Change::New);
        assert_eq!(keys(&ann.banners(NOW)), [31]);
        assert!(ann.maintenance(NOW).is_none());
        // The latest ones are held; the oldest leaves with its banner, and comes back as new.
        let flash = custom(32, AnnouncementSeverity::Warning, START_MS, 0, None, Some("x"));
        assert_eq!(ann.on_wire(flash.clone(), NOW), Change::New);
        for id in 100..100 + FLASHES_KEPT as u64 {
            ann.on_wire(with(&flash, |w| w.id = id), NOW);
        }
        assert!(!keys(&ann.banners(NOW)).contains(&32));
        assert_eq!(ann.on_wire(flash, NOW), Change::New);
    }

    #[test]
    fn banners_are_the_warnings_in_effect_critical_first_then_the_newest() {
        let mut ann = Announcements::default();
        let sev = |id, sev, start| custom(id, sev, start, 30, None, Some("x"));
        ann.on_wire(sev(1, AnnouncementSeverity::Warning, START_MS), NOW);
        ann.on_wire(sev(2, AnnouncementSeverity::Info, START_MS), NOW);
        ann.on_wire(sev(3, AnnouncementSeverity::Warning, START_MS + 1_000), NOW);
        ann.on_wire(sev(4, AnnouncementSeverity::Critical, START_MS), NOW);
        ann.on_wire(sev(5, AnnouncementSeverity::Other, START_MS - 1_000), NOW);
        assert_eq!(
            keys(&ann.banners(NOW)),
            [4, 3, 1, 5],
            "info is listed only; an unknown severity shows like warning"
        );
        // Its start ahead of this computer's clock does not hide it; its end does.
        ann.on_wire(sev(6, AnnouncementSeverity::Warning, NOW + 120_000), NOW);
        assert_eq!(keys(&ann.banners(NOW)), [4, 6, 3, 1, 5]);
        assert_eq!(
            keys(&ann.banners(START_MS + 30 * 60_000)),
            [6, 3],
            "the others are over"
        );
        // Gone once over, also after a further arrival forgot them.
        ann.on_wire(sev(7, AnnouncementSeverity::Info, NOW), START_MS + 31 * 60_000);
        assert!(ann.get(&(1, None)).is_none() && ann.get(&(6, None)).is_some());
    }

    #[test]
    fn a_closed_banner_stays_closed_until_a_later_revision() {
        let mut ann = Announcements::default();
        let a = upgrade(17, START_MS);
        ann.on_wire(a.clone(), NOW);
        ann.on_wire(upgrade(18, START_MS), NOW);
        assert!(!ann.dismiss(&(99, None)), "nothing held to close");
        assert!(ann.dismiss(&(17, None)));
        assert_eq!(keys(&ann.banners(NOW)), [18]);
        assert_eq!(
            ann.maintenance(NOW).map(|m| m.id),
            Some(18),
            "closing a banner hides no maintenance notice"
        );
        // The session's announcements are forgotten at a logout; the closed banner stays closed when
        // the next login brings the announcement again.
        ann.clear();
        assert!(ann.banners(NOW).is_empty());
        ann.on_wire(a.clone(), NOW);
        assert!(ann.banners(NOW).is_empty() && ann.is_dismissed(&a));
        // A later revision shows again.
        ann.on_wire(with(&a, |w| w.rev = 2), NOW);
        assert_eq!(keys(&ann.banners(NOW)), [17]);
        // Forgotten once over.
        ann.on_wire(
            custom(40, AnnouncementSeverity::Info, NOW, 30, None, Some("x")),
            START_MS + FIVE_MINUTES_MS,
        );
        assert!(!ann.is_dismissed(&a));
    }

    #[test]
    fn the_latest_maintenance_notice_outlives_a_logout_until_it_ends() {
        let mut ann = Announcements::default();
        let a = upgrade(17, START_MS);
        // `maintenance_done` is no maintenance notice, nor is any other category.
        let done = with(
            &custom(
                20,
                AnnouncementSeverity::Info,
                START_MS,
                10,
                Some("系统维护已完成，服务已恢复。"),
                None,
            ),
            |w| w.cat = AnnouncementCategory::Maintenance,
        );
        assert!(
            !is_maintenance(&done)
                && !is_maintenance(&custom(
                    21,
                    AnnouncementSeverity::Critical,
                    START_MS,
                    10,
                    None,
                    Some("x")
                ))
        );
        ann.on_wire(done, NOW);
        assert!(ann.maintenance(NOW).is_none());
        ann.on_wire(a.clone(), NOW);
        assert_eq!(ann.maintenance(NOW).map(|m| m.id), Some(17));
        // A logout (or the window's next login) forgets the session's announcements but this one.
        ann.clear();
        assert!(ann.get(&(17, None)).is_none() && ann.banners(NOW).is_empty());
        assert_eq!(ann.maintenance(NOW).map(|m| m.text(Lang::ZhCn)), Some(UPGRADE_ZH));
        assert!(
            ann.maintenance(START_MS + FIVE_MINUTES_MS).is_none(),
            "not after its end"
        );
        // The next login brings its tombstone (kunlun-system restarted): not held, so not listed,
        // and the notice is forgotten.
        assert_eq!(ann.on_wire(ended(&a), NOW), Change::Ignored);
        assert!(ann.maintenance(NOW).is_none());
        // The end of one notice leaves another one in effect.
        let b = upgrade(18, START_MS + 1_000);
        ann.on_wire(a.clone(), NOW);
        ann.on_wire(b.clone(), NOW);
        assert_eq!(ann.maintenance(NOW).map(|m| m.id), Some(18));
        assert_eq!(ann.on_wire(ended(&b), NOW), Change::Ended);
        assert_eq!(ann.maintenance(NOW).map(|m| m.id), Some(17));
        // One already over when it arrives (this computer's clock ahead) takes no other's place.
        assert_eq!(ann.on_wire(upgrade(19, START_MS - FIVE_MINUTES_MS), NOW), Change::New);
        ann.clear();
        assert_eq!(ann.maintenance(NOW).map(|m| m.id), Some(17), "kept in its place");
        // Over at its end, and forgotten by the next arrival.
        ann.on_wire(
            custom(40, AnnouncementSeverity::Info, NOW, 30, None, Some("x")),
            START_MS + FIVE_MINUTES_MS,
        );
        assert!(ann.last_maintenance.is_none());
    }
}
