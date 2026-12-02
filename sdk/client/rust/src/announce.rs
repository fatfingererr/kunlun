//! System announcements (系统公告) as a client sees them: texts kunlun-system sends to every
//! session, such as a maintenance notice before a restart.
//!
//! | What | On the wire | In the SDK |
//! |---|---|---|
//! | An announcement, or its end | `Notification{kind: 8}` whose text is JSON | [`is_announcement`], [`announcement`]: an [`Announcement`] |
//! | Its text in a language | `texts` by language tag | [`Announcement::text`]: the language asked for, else the other one, else the slug |
//!
//! The server sends an announcement to every session when it opens, and again to each session
//! that logs in while it lasts (right after the login response). Instant announcements
//! ([`Announcement::is_flash`]) go once, to the sessions online at that moment. An announcement
//! ended early arrives again with the same key, a higher `rev` and state `ended` (a tombstone),
//! also at a later login until its original end, so a client that missed the end while
//! disconnected takes it down.
//!
//! What a client keeps it by is [`Announcement::key`] `(id, occ)` (`occ` is the date of one day of
//! a daily announcement):
//!
//! | Received | Held | Do |
//! |---|---|---|
//! | `active` | nothing, or a lower `rev` | show it (list it; a banner from `warning` on, [`Severity::is_banner`](kunlun_common::announce::Severity::is_banner)) |
//! | `active` | the same `rev` | nothing (a repeat, for example after a reconnect) |
//! | `ended` | `active` with a lower `rev` | take it down |
//! | `ended` | nothing | nothing (it ended before this client saw it) |
//!
//! A lasting one is over at `end_ms` without any message. An announcement has no
//! [`Event`](crate::Event) of its own: it arrives as [`Event::Notification`](crate::Event::Notification),
//! so a client that does not know kind 8 lists it as a plain notification.
//!
//! ```
//! use kunlun_client::{ announcement, Lang, Notification, NotificationKind };
//!
//! let text = r#"{"v":1,"id":17,"rev":1,"occ":null,"state":"active","flash":false,"code":1001,"slug":"maintenance_upgrade","cat":"maintenance","sev":"warning","start_ms":1794990000000,"end_ms":1794990300000,"params":{"minutes":"5"},"texts":{"zh-CN":"系统维护升级中，预计 5 分钟后恢复。","en":"System maintenance and upgrade in progress; expected back in about 5 minutes."}}"#;
//! let n = Notification { kind: NotificationKind::Announcement as u16, market: None, ts_ms: 1794990000000, text: text.into() };
//! let a = announcement(&n).unwrap();
//! assert_eq!((a.key(), a.is_ended(), a.code_text()), ((17, None), false, "A1001".to_string()));
//! assert_eq!(a.text(Lang::ZhCn), "系统维护升级中，预计 5 分钟后恢复。");
//! assert!(a.sev.is_banner());
//! ```

use std::ops::Deref;

use kunlun_common::wire::client::{Notification, NotificationKind};

pub use kunlun_common::announce::{
    AnnouncementWire, Category as AnnouncementCategory, ItemState as AnnouncementState,
    Severity as AnnouncementSeverity, Texts as AnnouncementTexts,
};

use crate::i18n::Lang;

/// Notification kind of an announcement.
pub const ANNOUNCEMENT_KIND: u16 = NotificationKind::Announcement as u16;

/// One announcement as received (its wire fields through `Deref`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Announcement {
    /// The wire form.
    pub wire: AnnouncementWire,
}

impl Deref for Announcement {
    type Target = AnnouncementWire;

    fn deref(&self) -> &AnnouncementWire {
        &self.wire
    }
}

impl Announcement {
    /// The text in `lang`, else in the other language, else the slug.
    pub fn text(&self, lang: Lang) -> &str {
        self.wire.text(lang == Lang::ZhCn)
    }

    /// What a client keeps it by: `(id, occ)`.
    pub fn key(&self) -> (u64, Option<String>) {
        self.wire.key()
    }

    /// Whether it says the announcement ended early.
    pub fn is_ended(&self) -> bool {
        self.wire.is_ended()
    }

    /// Whether it is instant: shown once, never sent again.
    pub fn is_flash(&self) -> bool {
        self.wire.flash
    }

    /// The code as people read it (`A1001`).
    pub fn code_text(&self) -> String {
        kunlun_common::announce::code_text(self.wire.code)
    }

    /// Whether it is in its window at `now_ms` (live, started, before its end).
    pub fn is_live_at(&self, now_ms: i64) -> bool {
        self.wire.is_live_at(now_ms)
    }

    /// Whether it replaces `held` of the same key: a higher `rev`.
    pub fn supersedes(&self, held: &Announcement) -> bool {
        self.key() == held.key() && self.wire.rev > held.wire.rev
    }
}

/// Whether `n` is a system announcement (notification kind 8).
pub fn is_announcement(n: &Notification) -> bool {
    n.kind == ANNOUNCEMENT_KIND
}

/// The announcement `n` carries; `None` for another kind and for a text that does not read (show
/// it as a plain notification then).
pub fn announcement(n: &Notification) -> Option<Announcement> {
    AnnouncementWire::from_notification(n).map(|wire| Announcement { wire })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{describe_notification_kind, Describe};

    fn n(text: &str) -> Notification {
        Notification {
            kind: ANNOUNCEMENT_KIND,
            market: None,
            ts_ms: 1,
            text: text.into(),
        }
    }

    const ACTIVE: &str = r#"{"v":1,"id":17,"rev":1,"occ":"2026-11-18","state":"active","flash":false,"code":9000,"slug":"custom","cat":"general","sev":"info","start_ms":1,"end_ms":10,"params":{},"texts":{"en":"10 minutes to the close."}}"#;

    #[test]
    fn kind_8_reads_as_an_announcement() {
        assert_eq!(ANNOUNCEMENT_KIND, 8);
        let a = announcement(&n(ACTIVE)).unwrap();
        assert!(is_announcement(&n(ACTIVE)));
        assert_eq!(
            (a.key(), a.is_ended(), a.is_flash(), a.code_text()),
            ((17, Some("2026-11-18".into())), false, false, "A9000".to_string())
        );
        assert_eq!(
            (a.text(Lang::ZhCn), a.text(Lang::En)),
            ("10 minutes to the close.", "10 minutes to the close."),
            "the other language when one is missing"
        );
        assert!(a.is_live_at(5) && !a.is_live_at(10));
        let ended = announcement(&n(&ACTIVE
            .replace("\"rev\":1", "\"rev\":2")
            .replace("\"active\"", "\"ended\"")))
        .unwrap();
        assert!(ended.is_ended() && ended.supersedes(&a) && !a.supersedes(&ended));
        // Another kind, or a text that does not read: not an announcement.
        assert!(announcement(&Notification { kind: 1, ..n(ACTIVE) }).is_none());
        assert!(announcement(&n("maintenance at 16:00")).is_none());
        // A newer format still reads its texts and severity.
        let v2 = announcement(&n(
            r#"{"v":2,"id":3,"sev":"critical","texts":{"zh-CN":"重要"},"shape":"new"}"#,
        ))
        .unwrap();
        assert_eq!((v2.sev, v2.text(Lang::En)), (AnnouncementSeverity::Critical, "重要"));
    }

    #[test]
    fn kind_category_and_severity_are_described() {
        assert_eq!(describe_notification_kind(8, Lang::ZhCn), "系统公告");
        assert_eq!(describe_notification_kind(8, Lang::En), "Announcement");
        assert_eq!(
            (
                AnnouncementCategory::Maintenance.describe(Lang::ZhCn),
                AnnouncementSeverity::Warning.describe(Lang::En)
            ),
            ("维护", "Warning")
        );
        assert_eq!(AnnouncementCategory::Other.describe(Lang::En), "General");
    }
}
