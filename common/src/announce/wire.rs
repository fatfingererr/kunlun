//! Announcements on the wire.
//!
//! # Clients: `Notification` kind 8
//!
//! kunlun-dispatch sends an announcement as `Notification{kind: 8, market: 0, ts_ms: start_ms,
//! text}` whose `text` is the compact JSON of [`AnnouncementWire`] (at most
//! [`MAX_WIRE_BYTES`](super::MAX_WIRE_BYTES) bytes, never cut):
//!
//! ```json
//! {"v":1,"id":17,"rev":1,"occ":null,"state":"active","flash":false,
//!  "code":1001,"slug":"maintenance_upgrade","cat":"maintenance","sev":"warning",
//!  "start_ms":1794990000000,"end_ms":1794990300000,"params":{"minutes":"5"},
//!  "texts":{"zh-CN":"系统维护升级中，预计 5 分钟后恢复。","en":"System maintenance and upgrade in progress; expected back in about 5 minutes."}}
//! ```
//!
//! An announcement ended early arrives again with the same `id` and `occ`, one `rev` higher,
//! `state` `ended` and its original `end_ms` (a tombstone). Unknown members are ignored; a text of
//! a newer format (`v` above [`WIRE_VERSION`]) is read for `texts`, `sev`, `start_ms` and `end_ms`
//! only.
//!
//! # kunlun-system ↔ kunlun-dispatch (K25)
//!
//! | Direction | First byte | JSON |
//! |---|---|---|
//! | dispatch → system | `0x03` subscribe | [`AnnounceSubscribe`], answered (ProcessReply) by [`AnnounceSubscribeAnswer`]; then system pushes the whole set |
//! | system → dispatch | `0x08` push | [`AnnouncePush::Set`]: every lasting announcement in its window and every tombstone before its end; [`AnnouncePush::Flash`]: one instant announcement |
//! | dispatch → system | `0x09` acknowledgment | [`AnnounceAck`]: the sessions the push was queued for |
//!
//! `boot` is a random u64 kunlun-system draws at every start (16 lowercase hex digits);
//! `set_rev` and `flash_seq` count from 1 within one `boot`. A receiver takes a set of a new
//! `boot`, and within one `boot` only a higher `set_rev`.

use std::collections::BTreeMap;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Category, Severity, Texts, MAX_WIRE_BYTES};
use crate::system_redundant_client::{KIND_PREFIX_ANNOUNCE_ACK, KIND_PREFIX_ANNOUNCE_PUSH};
use crate::wire::client::{Notification, NotificationKind};

/// Format version of [`AnnouncementWire`].
pub const WIRE_VERSION: u32 = 1;
/// Notification kind of an announcement.
pub const NOTIFICATION_KIND: u16 = NotificationKind::Announcement as u16;
/// `action` of the subscription.
pub const ACTION_SUBSCRIBE: &str = "subscribe_announcements";

/// `boot` as on the wire: 16 lowercase hex digits.
pub fn boot_text(boot: u64) -> String {
    format!("{boot:016x}")
}

/// Whether an announcement on the wire is live or ended early.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    /// In its window (or an instant one).
    #[default]
    Active,
    /// Ended early: a tombstone until its original end.
    Ended,
}

impl ItemState {
    /// Text form.
    pub const fn as_str(self) -> &'static str {
        match self {
            ItemState::Active => "active",
            ItemState::Ended => "ended",
        }
    }
}

/// One announcement as a client gets it (the JSON text of notification kind 8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnouncementWire {
    /// Format version ([`WIRE_VERSION`]).
    pub v: u32,
    /// Number of the announcement.
    pub id: u64,
    /// Revision: 1 at creation, one more for an end.
    pub rev: u32,
    /// Local date of a daily occurrence; none for a one-time announcement.
    #[serde(default)]
    pub occ: Option<String>,
    /// Live or ended early.
    #[serde(default)]
    pub state: ItemState,
    /// Instant: shown once, never sent again at login.
    #[serde(default)]
    pub flash: bool,
    /// Code (`1001`, shown `A1001`).
    #[serde(default)]
    pub code: u16,
    /// Slug of the code.
    #[serde(default)]
    pub slug: String,
    /// Category.
    #[serde(default)]
    pub cat: Category,
    /// Severity: `warning` and above show as a banner.
    #[serde(default)]
    pub sev: Severity,
    /// Start of the window (UTC milliseconds).
    #[serde(default)]
    pub start_ms: Option<i64>,
    /// End of the window (UTC milliseconds); none for an instant announcement.
    #[serde(default)]
    pub end_ms: Option<i64>,
    /// Parameters as the operator gave them.
    #[serde(default)]
    pub params: BTreeMap<String, String>,
    /// Rendered texts by language.
    #[serde(default)]
    pub texts: Texts,
}

impl AnnouncementWire {
    /// What a client keys it by: `(id, occ)`.
    pub fn key(&self) -> (u64, Option<String>) {
        (self.id, self.occ.clone())
    }

    /// Whether it is a tombstone.
    pub fn is_ended(&self) -> bool {
        self.state == ItemState::Ended
    }

    /// Whether it was written in a newer format than this version reads in full.
    pub fn is_newer_format(&self) -> bool {
        self.v > WIRE_VERSION
    }

    /// Whether it is in its window at `now_ms`: started, not ended early and before its end
    /// (an instant one never is).
    pub fn is_live_at(&self, now_ms: i64) -> bool {
        !self.is_ended() && self.start_ms.is_none_or(|s| s <= now_ms) && self.end_ms.is_some_and(|e| now_ms < e)
    }

    /// The text of the preferred language, else the other one, else the slug.
    pub fn text(&self, prefer_zh_cn: bool) -> &str {
        self.texts.pick(prefer_zh_cn).unwrap_or(&self.slug)
    }

    /// The compact JSON text; an error when it is longer than
    /// [`MAX_WIRE_BYTES`](super::MAX_WIRE_BYTES).
    pub fn to_text(&self) -> Result<String, String> {
        let text = serde_json::to_string(self).map_err(|e| e.to_string())?;
        if text.len() > MAX_WIRE_BYTES {
            return Err(format!(
                "announcement {} is {} bytes on the wire; at most {MAX_WIRE_BYTES} are allowed",
                self.id,
                text.len()
            ));
        }
        Ok(text)
    }

    /// Reads a JSON text. Unknown members are ignored; a text of a newer format is read for
    /// `texts`, `sev`, `start_ms` and `end_ms` (the rest as far as it reads).
    pub fn from_text(text: &str) -> Result<Self, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| format!("not an announcement: {e}"))?;
        Self::from_value(&v)
    }

    /// [`AnnouncementWire::from_text`] of a parsed JSON value.
    pub fn from_value(v: &Value) -> Result<Self, String> {
        let version = v
            .get("v")
            .and_then(Value::as_u64)
            .ok_or("an announcement needs its format version v")?;
        if version <= u64::from(WIRE_VERSION) {
            return serde_json::from_value(v.clone()).map_err(|e| format!("not an announcement: {e}"));
        }
        fn read<T: DeserializeOwned + Default>(v: &Value, key: &str) -> T {
            v.get(key)
                .cloned()
                .and_then(|x| serde_json::from_value(x).ok())
                .unwrap_or_default()
        }
        Ok(Self {
            v: u32::try_from(version).unwrap_or(u32::MAX),
            id: read(v, "id"),
            rev: read(v, "rev"),
            occ: read(v, "occ"),
            state: read(v, "state"),
            flash: read(v, "flash"),
            code: read(v, "code"),
            slug: read(v, "slug"),
            cat: read(v, "cat"),
            sev: read(v, "sev"),
            start_ms: read(v, "start_ms"),
            end_ms: read(v, "end_ms"),
            params: read(v, "params"),
            texts: read(v, "texts"),
        })
    }

    /// The client notification: kind 8, no market, `ts_ms` the start (`now_ms` when there is
    /// none).
    pub fn to_notification(&self, now_ms: i64) -> Result<Notification, String> {
        let ts = self.start_ms.unwrap_or(now_ms).max(0);
        Ok(Notification {
            kind: NOTIFICATION_KIND,
            market: None,
            ts_ms: u64::try_from(ts).unwrap_or(0),
            text: self.to_text()?,
        })
    }

    /// The announcement a notification carries; none for another kind or a text that does not
    /// read.
    pub fn from_notification(n: &Notification) -> Option<Self> {
        if n.kind == NOTIFICATION_KIND {
            Self::from_text(&n.text).ok()
        } else {
            None
        }
    }
}

/// The subscription of kunlun-dispatch (`0x03`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnounceSubscribe {
    /// [`ACTION_SUBSCRIBE`].
    pub action: String,
    /// The subscribing service.
    pub service: String,
}

impl AnnounceSubscribe {
    /// The subscription of `service`.
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            action: ACTION_SUBSCRIBE.to_string(),
            service: service.into(),
        }
    }

    /// JSON body.
    pub fn to_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }
}

/// Answer to a subscription: `{"ok":true,"boot":"…","set_rev":42}` or
/// `{"ok":false,"error":"…"}` (not served; an older kunlun-system answers the same way).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnounceSubscribeAnswer {
    /// Registered.
    pub ok: bool,
    /// Why not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// kunlun-system's `boot`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot: Option<String>,
    /// The current `set_rev` (the set pushed next).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_rev: Option<u64>,
}

impl AnnounceSubscribeAnswer {
    /// Reads a ProcessReply body (leading bytes before the JSON object are skipped).
    pub fn from_reply(reply: &[u8]) -> Result<Self, String> {
        let start = reply.iter().position(|b| *b == b'{').unwrap_or(0);
        serde_json::from_slice(&reply[start..]).map_err(|e| format!("unreadable answer: {e}"))
    }
}

/// A push of kunlun-system (`0x08`). `T` is [`AnnouncementWire`] where it is built, or a JSON
/// value where the items are passed on unchanged.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AnnouncePush<T = AnnouncementWire> {
    /// The whole set: every lasting announcement in its window and every tombstone before its
    /// end, by start.
    Set {
        /// Start of kunlun-system.
        boot: String,
        /// Number of the set within `boot`, from 1.
        set_rev: u64,
        /// kunlun-system's time of the set (UTC milliseconds).
        now_ms: i64,
        /// The announcements.
        items: Vec<T>,
    },
    /// One instant announcement.
    Flash {
        /// Start of kunlun-system.
        boot: String,
        /// Number of the instant push within `boot`, from 1.
        flash_seq: u64,
        /// kunlun-system's time of the push (UTC milliseconds).
        now_ms: i64,
        /// The announcement (`flash: true`).
        item: T,
    },
}

impl<T> AnnouncePush<T> {
    /// `boot` of the push.
    pub fn boot(&self) -> &str {
        match self {
            AnnouncePush::Set { boot, .. } | AnnouncePush::Flash { boot, .. } => boot,
        }
    }
}

impl<T: Serialize> AnnouncePush<T> {
    /// The payload: [`KIND_PREFIX_ANNOUNCE_PUSH`] and the JSON.
    pub fn payload(&self) -> Result<Vec<u8>, serde_json::Error> {
        let mut out = vec![KIND_PREFIX_ANNOUNCE_PUSH];
        serde_json::to_writer(&mut out, self)?;
        Ok(out)
    }
}

impl<T: DeserializeOwned> AnnouncePush<T> {
    /// Reads a payload, with or without its first byte.
    pub fn from_payload(payload: &[u8]) -> Result<Self, String> {
        let body = match payload.split_first() {
            Some((&KIND_PREFIX_ANNOUNCE_PUSH, rest)) => rest,
            _ => payload,
        };
        serde_json::from_slice(body).map_err(|e| format!("not an announcement push: {e}"))
    }
}

/// Acknowledgment of a push (`0x09`): only that the push arrived and how many sessions it was
/// queued for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AnnounceAck {
    /// Of a set; an outdated set is acknowledged with zeros.
    Set {
        /// `boot` of the set.
        boot: String,
        /// `set_rev` of the set.
        set_rev: u64,
        /// The acknowledging service.
        service: String,
        /// Sessions the set's new items and ends were queued for.
        sessions: u64,
        /// New items (or new revisions) sent to the sessions.
        new_items: u64,
        /// Ends sent to the sessions.
        ended_items: u64,
    },
    /// Of an instant announcement.
    Flash {
        /// `boot` of the push.
        boot: String,
        /// `flash_seq` of the push.
        flash_seq: u64,
        /// The acknowledging service.
        service: String,
        /// Sessions it was queued for.
        sessions: u64,
    },
}

impl AnnounceAck {
    /// JSON body (the client prefixes [`KIND_PREFIX_ANNOUNCE_ACK`]).
    pub fn to_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    /// Reads an acknowledgment, with or without its first byte.
    pub fn from_json(body: &[u8]) -> Result<Self, String> {
        let body = match body.split_first() {
            Some((&KIND_PREFIX_ANNOUNCE_ACK, rest)) => rest,
            _ => body,
        };
        serde_json::from_slice(body).map_err(|e| format!("not an announcement acknowledgment: {e}"))
    }

    /// `boot` of the acknowledged push.
    pub fn boot(&self) -> &str {
        match self {
            AnnounceAck::Set { boot, .. } | AnnounceAck::Flash { boot, .. } => boot,
        }
    }
}
