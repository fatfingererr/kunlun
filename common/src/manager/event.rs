//! Events kunlun-system pushes to logged-in manager-app sessions (`0xB1 ManagerEvent`).
//!
//! ```json
//! { "seq": 3, "ts_us": 1762308000600000, "event": "store.mode", "mode": "data_unavailable",
//!   "since_us": 1762308000600000, "reason": "data_unavailable", "data_restarts": 1, "launcher_gave_up": false }
//! ```
//!
//! `seq` counts the events of one session from 1; a client that sees a gap (or reconnects)
//! refetches what it shows. Events are hints for refreshing views: the state they announce can
//! always be read with an operation. An event name this version does not know reads as
//! [`EventBody::Unknown`] and is skipped.
//!
//! | `event` | When | Content |
//! |---|---|---|
//! | `store.mode` | kunlun-system's store mode or the data service's restart state changes | [`StoreModeEvent`] |
//! | `account.emergency` | An emergency suspension was pushed (`pending`) or written to the database (`persisted`) | [`AccountEmergencyEvent`] |
//! | `transfer.state` | A transfer of a fund the session sees changed state (also an in-doubt one that got confirmed) | [`TransferStateEvent`] |
//! | `directory.published` | A publication went out | [`DirectoryPublishedEvent`] |
//! | `session.revoked` | The session is being closed (user disabled, password reset, server stopping) | [`SessionRevokedEvent`] |
//! | `risk.changed` | The risk settings of an account of a fund the session sees changed (a `risk.*` write or an intraday funding adjustment) | [`RiskChangedEvent`] |
//! | `task.changed` | A task of a fund the session sees changed (a `task.*` write, assignments removed by kunlun-system), or the daily evaluation of the fund's tasks was recorded (one event per fund, `task_id` 0) | [`TaskChangedEvent`] |
//! | `announcement` | A system announcement for managers (`audience` `managers` or `all`) opened its window, was sent as an instant one, or ended early; every session gets it | [`AnnouncementEvent`] |

use serde::{Deserialize, Serialize};

use super::error::StoreUnavailableReason;
use super::model::{LedgerEventKind, StoreMode, TransferKind, TransferState};
use crate::account_id::FullAccount;
use crate::announce::{Audience, Category, ItemState, Severity, Texts};
use crate::directory::PublishReason;
use crate::risk::RiskDay;
use crate::system_store::DataStoreMode;
use crate::task::TaskDay;

/// One pushed event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// Number of the event in the session, from 1.
    pub seq: u64,
    /// Event time.
    pub ts_us: i64,
    /// The event.
    #[serde(flatten)]
    pub body: EventBody,
}

impl Event {
    /// JSON body of `0xB1`.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    /// Decode the JSON body of `0xB1`.
    pub fn decode(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(bytes)
    }
}

/// Content of an event, tagged by `event`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event")]
pub enum EventBody {
    /// `store.mode`.
    #[serde(rename = "store.mode")]
    StoreMode(StoreModeEvent),
    /// `account.emergency`.
    #[serde(rename = "account.emergency")]
    AccountEmergency(AccountEmergencyEvent),
    /// `transfer.state`.
    #[serde(rename = "transfer.state")]
    TransferState(TransferStateEvent),
    /// `directory.published`.
    #[serde(rename = "directory.published")]
    DirectoryPublished(DirectoryPublishedEvent),
    /// `session.revoked`.
    #[serde(rename = "session.revoked")]
    SessionRevoked(SessionRevokedEvent),
    /// `risk.changed`.
    #[serde(rename = "risk.changed")]
    RiskChanged(RiskChangedEvent),
    /// `task.changed`.
    #[serde(rename = "task.changed")]
    TaskChanged(TaskChangedEvent),
    /// `announcement`.
    #[serde(rename = "announcement")]
    Announcement(AnnouncementEvent),
    /// An event this version does not know.
    #[serde(other)]
    Unknown,
}

impl EventBody {
    /// Name of the event, as on the wire (`unknown` for an unknown one).
    pub const fn name(&self) -> &'static str {
        match self {
            EventBody::StoreMode(_) => "store.mode",
            EventBody::AccountEmergency(_) => "account.emergency",
            EventBody::TransferState(_) => "transfer.state",
            EventBody::DirectoryPublished(_) => "directory.published",
            EventBody::SessionRevoked(_) => "session.revoked",
            EventBody::RiskChanged(_) => "risk.changed",
            EventBody::TaskChanged(_) => "task.changed",
            EventBody::Announcement(_) => "announcement",
            EventBody::Unknown => "unknown",
        }
    }
}

/// `store.mode`: the store or the data service changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreModeEvent {
    /// kunlun-system's store mode.
    pub mode: StoreMode,
    /// Since when.
    pub since_us: i64,
    /// The E6100 reason writes get in this mode.
    #[serde(default)]
    pub reason: Option<StoreUnavailableReason>,
    /// The data service's storage mode, when known.
    #[serde(default)]
    pub data_mode: Option<DataStoreMode>,
    /// Restarts of the data service in the launcher's current window.
    #[serde(default)]
    pub data_restarts: u32,
    /// The launcher gave up restarting the data service; an operator must act.
    #[serde(default)]
    pub launcher_gave_up: bool,
}

/// Progress of an emergency suspension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmergencyState {
    /// Pushed to the consumers; not yet in the database.
    Pending,
    /// Written to the database.
    Persisted,
}

/// `account.emergency`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountEmergencyEvent {
    /// Account.
    pub full_account: FullAccount,
    /// Progress.
    pub state: EmergencyState,
    /// The emergency publication.
    pub generation: u64,
    /// Emergency journal record.
    pub record_uid: String,
}

/// `transfer.state`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferStateEvent {
    /// Transaction.
    pub txn_uid: String,
    /// Kind.
    pub kind: TransferKind,
    /// Fund.
    pub fund_code: String,
    /// Account of an allocation or recall.
    #[serde(default)]
    pub full_account: Option<FullAccount>,
    /// New state.
    pub state: TransferState,
    /// The event that caused it.
    pub event_kind: LedgerEventKind,
    /// Publication involved.
    #[serde(default)]
    pub generation: Option<u64>,
    /// Cash that took effect.
    #[serde(default)]
    pub applied_amount_minor: Option<i64>,
    /// Shares that took effect.
    #[serde(default)]
    pub applied_qty: Option<i64>,
    /// Cash cut.
    #[serde(default)]
    pub cut_amount_minor: Option<i64>,
    /// Shares cut.
    #[serde(default)]
    pub cut_qty: Option<i64>,
    /// Why less or nothing took effect.
    #[serde(default)]
    pub reason_code: Option<String>,
    /// Idempotency key of the request that created the transfer, so a client can settle a
    /// request it is still retrying.
    #[serde(default)]
    pub request_id: Option<String>,
}

/// `directory.published`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryPublishedEvent {
    /// Generation.
    pub generation: u64,
    /// Why.
    pub reason: PublishReason,
    /// Publication time.
    pub published_us: i64,
    /// Accounts in the `auth` view.
    pub account_count: u64,
}

/// `session.revoked`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRevokedEvent {
    /// Why: `user_disabled`, `password_reset`, `logged_out`, `server_stopping`, or another
    /// reason.
    pub reason: String,
}

/// `risk.changed`: `{"full_account":"B0010000001","day":"2026-11-10","version":8}`; a client
/// reads the `risk.*` operations again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskChangedEvent {
    /// Account.
    pub full_account: FullAccount,
    /// Risk day of the settings.
    pub day: RiskDay,
    /// Version of the account's risk settings after the change.
    pub version: u64,
}

/// What made a task change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskChangeCause {
    /// `task.create`.
    Created,
    /// `task.update`, `task.remove` of some accounts, or accounts removed by kunlun-system.
    Updated,
    /// The whole task was removed.
    Removed,
    /// The daily evaluation of the fund's tasks was recorded.
    Evaluated,
}

impl TaskChangeCause {
    /// Text form, as on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            TaskChangeCause::Created => "created",
            TaskChangeCause::Updated => "updated",
            TaskChangeCause::Removed => "removed",
            TaskChangeCause::Evaluated => "evaluated",
        }
    }
}

/// `task.changed`: `{"task_id":12,"fund":"A001","rev":3,"cause":"updated"}`, or after the daily
/// evaluation `{"task_id":0,"fund":"A001","rev":0,"cause":"evaluated","eval_day":"2026-11-12"}`;
/// a client reads the `task.*` operations again. Only admins and the managers of the fund get it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskChangedEvent {
    /// Task (0 for an evaluation of the fund's tasks).
    pub task_id: u64,
    /// Fund.
    pub fund: String,
    /// Revision of the task after the change (0 for an evaluation).
    pub rev: u32,
    /// What made it change.
    pub cause: TaskChangeCause,
    /// Evaluation day of an evaluation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eval_day: Option<TaskDay>,
}

/// `announcement`: a system announcement for managers, as the trading clients get it (same `id`,
/// `rev`, `occ` and `state`) plus its audience.
///
/// ```json
/// {"seq":12,"ts_us":1794990000001000,"event":"announcement","id":17,"rev":1,"occ":null,"state":"active",
///  "flash":false,"code":1001,"slug":"maintenance_upgrade","cat":"maintenance","sev":"warning","audience":"all",
///  "start_ms":1794990000000,"end_ms":1794990300000,"texts":{"zh-CN":"…","en":"…"}}
/// ```
///
/// A client keys it by `(id, occ)` like the trading clients: a higher `rev` replaces it, `ended`
/// takes it down before `end_ms`. The announcements in force at login are read with
/// `announcement.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnouncementEvent {
    /// Number of the announcement.
    pub id: u64,
    /// Revision: 1 at creation, one more for an end.
    pub rev: u32,
    /// Local date of a daily occurrence.
    #[serde(default)]
    pub occ: Option<String>,
    /// `active` (in its window, or an instant one) or `ended` (ended early).
    pub state: ItemState,
    /// Instant: shown once.
    #[serde(default)]
    pub flash: bool,
    /// Code (`1001`).
    pub code: u16,
    /// Slug of the code.
    pub slug: String,
    /// Category.
    pub cat: Category,
    /// Severity.
    pub sev: Severity,
    /// Who gets it.
    pub audience: Audience,
    /// Start of the window (UTC milliseconds).
    #[serde(default)]
    pub start_ms: Option<i64>,
    /// End of the window (UTC milliseconds); none for an instant announcement.
    #[serde(default)]
    pub end_ms: Option<i64>,
    /// Rendered texts by language.
    #[serde(default)]
    pub texts: Texts,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events() -> Vec<EventBody> {
        vec![
            EventBody::StoreMode(StoreModeEvent {
                mode: StoreMode::DataUnavailable,
                since_us: 1_762_308_000_600_000,
                reason: Some(StoreUnavailableReason::DataUnavailable),
                data_mode: None,
                data_restarts: 1,
                launcher_gave_up: false,
            }),
            EventBody::AccountEmergency(AccountEmergencyEvent {
                full_account: "B0010000002".parse().unwrap(),
                state: EmergencyState::Persisted,
                generation: 10,
                record_uid: "01JE00000000000000000000E1".into(),
            }),
            EventBody::TransferState(TransferStateEvent {
                txn_uid: "01JD00000000000000000000T7".into(),
                kind: TransferKind::Recall,
                fund_code: "B001".into(),
                full_account: Some("B0010000001".parse().unwrap()),
                state: TransferState::Partial,
                event_kind: LedgerEventKind::AppliedPartial,
                generation: Some(8),
                applied_amount_minor: None,
                applied_qty: Some(499_000),
                cut_amount_minor: None,
                cut_qty: Some(1_000),
                reason_code: Some("insufficient_sellable_qty".into()),
                request_id: Some("r-12".into()),
            }),
            EventBody::DirectoryPublished(DirectoryPublishedEvent {
                generation: 9,
                reason: PublishReason::Scheduled,
                published_us: 1_762_300_800_000_000,
                account_count: 5,
            }),
            EventBody::SessionRevoked(SessionRevokedEvent {
                reason: "user_disabled".into(),
            }),
            EventBody::RiskChanged(RiskChangedEvent {
                full_account: "B0010000001".parse().unwrap(),
                day: "2026-11-10".parse().unwrap(),
                version: 8,
            }),
            EventBody::TaskChanged(TaskChangedEvent {
                task_id: 12,
                fund: "A001".into(),
                rev: 3,
                cause: TaskChangeCause::Updated,
                eval_day: None,
            }),
            EventBody::Announcement(announcement_event()),
        ]
    }

    fn announcement_event() -> AnnouncementEvent {
        AnnouncementEvent {
            id: 17,
            rev: 1,
            occ: None,
            state: ItemState::Active,
            flash: false,
            code: 1001,
            slug: "maintenance_upgrade".into(),
            cat: Category::Maintenance,
            sev: Severity::Warning,
            audience: Audience::All,
            start_ms: Some(1_794_990_000_000),
            end_ms: Some(1_794_990_300_000),
            texts: Texts::new(
                "系统维护升级中，预计 5 分钟后恢复。",
                "System maintenance and upgrade in progress; expected back in about 5 minutes.",
            ),
        }
    }

    #[test]
    fn announcements_carry_the_client_fields_and_the_audience() {
        let ev = Event {
            seq: 12,
            ts_us: 1_794_990_000_001_000,
            body: EventBody::Announcement(announcement_event()),
        };
        let text = String::from_utf8(ev.encode().unwrap()).unwrap();
        assert!(
            text.starts_with(r#"{"seq":12,"ts_us":1794990000001000,"event":"announcement","id":17,"rev":1,"occ":null,"state":"active","flash":false,"code":1001,"slug":"maintenance_upgrade","cat":"maintenance","sev":"warning","audience":"all","start_ms":1794990000000,"end_ms":1794990300000,"texts":{"zh-CN":"#),
            "{text}"
        );
        assert_eq!(Event::decode(text.as_bytes()).unwrap(), ev);
        assert_eq!(ev.body.name(), "announcement");
        // A tombstone of a daily occurrence.
        let ended = Event::decode(
            br#"{"seq":13,"ts_us":2,"event":"announcement","id":18,"rev":2,"occ":"2026-11-18","state":"ended","code":9000,"slug":"custom","cat":"general","sev":"info","audience":"managers","start_ms":1,"end_ms":2,"texts":{"en":"x"}}"#
        ).unwrap();
        let EventBody::Announcement(a) = ended.body else {
            panic!("not announcement")
        };
        assert_eq!(
            (a.state, a.occ.as_deref(), a.audience, a.flash),
            (ItemState::Ended, Some("2026-11-18"), Audience::Managers, false)
        );
    }

    #[test]
    fn events_round_trip_tagged_by_name() {
        for (i, body) in events().into_iter().enumerate() {
            let ev = Event {
                seq: i as u64 + 1,
                ts_us: 5,
                body,
            };
            let bytes = ev.encode().unwrap();
            let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(v["event"], ev.body.name());
            assert_eq!(v["seq"], i as u64 + 1);
            assert_eq!(Event::decode(&bytes).unwrap(), ev);
        }
        let text = String::from_utf8(
            Event {
                seq: 3,
                ts_us: 7,
                body: events().remove(0),
            }
            .encode()
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            text,
            r#"{"seq":3,"ts_us":7,"event":"store.mode","mode":"data_unavailable","since_us":1762308000600000,"reason":"data_unavailable","data_mode":null,"data_restarts":1,"launcher_gave_up":false}"#
        );
    }

    #[test]
    fn risk_changes_name_the_account_day_and_version() {
        let ev = Event {
            seq: 4,
            ts_us: 9,
            body: EventBody::RiskChanged(RiskChangedEvent {
                full_account: "B0010000001".parse().unwrap(),
                day: "2026-11-10".parse().unwrap(),
                version: 8,
            }),
        };
        let text = String::from_utf8(ev.encode().unwrap()).unwrap();
        assert_eq!(
            text,
            r#"{"seq":4,"ts_us":9,"event":"risk.changed","full_account":"B0010000001","day":"2026-11-10","version":8}"#
        );
        assert_eq!(Event::decode(text.as_bytes()).unwrap(), ev);
        assert_eq!(ev.body.name(), "risk.changed");
    }

    #[test]
    fn task_changes_name_the_task_fund_and_cause() {
        let ev = Event {
            seq: 5,
            ts_us: 9,
            body: EventBody::TaskChanged(TaskChangedEvent {
                task_id: 12,
                fund: "A001".into(),
                rev: 3,
                cause: TaskChangeCause::Updated,
                eval_day: None,
            }),
        };
        let text = String::from_utf8(ev.encode().unwrap()).unwrap();
        assert_eq!(
            text,
            r#"{"seq":5,"ts_us":9,"event":"task.changed","task_id":12,"fund":"A001","rev":3,"cause":"updated"}"#
        );
        assert_eq!(Event::decode(text.as_bytes()).unwrap(), ev);
        assert_eq!(ev.body.name(), "task.changed");
        let eval = Event::decode(br#"{"seq":6,"ts_us":10,"event":"task.changed","task_id":0,"fund":"A001","rev":0,"cause":"evaluated","eval_day":"2026-11-12"}"#).unwrap();
        let EventBody::TaskChanged(e) = eval.body else {
            panic!("not task.changed")
        };
        assert_eq!(
            (e.task_id, e.cause, e.eval_day.map(|d| d.to_string())),
            (0, TaskChangeCause::Evaluated, Some("2026-11-12".into()))
        );
        for c in [
            TaskChangeCause::Created,
            TaskChangeCause::Updated,
            TaskChangeCause::Removed,
            TaskChangeCause::Evaluated,
        ] {
            assert_eq!(serde_json::to_value(c).unwrap(), c.as_str());
        }
    }

    #[test]
    fn unknown_events_are_skipped() {
        let ev = Event::decode(br#"{"seq":9,"ts_us":1,"event":"bank.changed","fund_code":"B001"}"#).unwrap();
        assert_eq!((ev.seq, ev.body.clone()), (9, EventBody::Unknown));
        assert_eq!(ev.body.name(), "unknown");
        // A known event with extra fields from a newer server still decodes.
        let ev =
            Event::decode(br#"{"seq":1,"ts_us":1,"event":"session.revoked","reason":"password_reset","by":"admin"}"#)
                .unwrap();
        assert_eq!(
            ev.body,
            EventBody::SessionRevoked(SessionRevokedEvent {
                reason: "password_reset".into()
            })
        );
        assert!(
            Event::decode(br#"{"seq":1,"event":"session.revoked","reason":"x"}"#).is_err(),
            "ts_us is required"
        );
    }
}
