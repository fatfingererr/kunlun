//! Orders the account service holds in its off-hours queue.
//!
//! Outside a market's trading hours the account service may keep a day limit order and send it
//! to the venue shortly before the next session opens. Nothing on the wire is added for it: the
//! queue speaks through [`OrderStatus`] messages, their `ord_status` and their English `text`.
//!
//! | `ord_status` | `text` | [`QueueStatus`] |
//! |---|---|---|
//! | `A` PendingNew | `queued release_at=2026-11-05T09:29:00+08:00 day=20261105` | [`QueueStatus::Queued`] |
//! | `A` PendingNew | `queued release_at=… day=… replaced` (amended while queued) | [`QueueStatus::Queued`] with [`QueuedInfo::replaced`] |
//! | `4` Canceled | `canceled in queue` | [`QueueStatus::CanceledInQueue`] |
//! | `C` Expired | `expired in queue: <reason>` | [`QueueStatus::ExpiredInQueue`] |
//! | `8` Rejected | `release: <reason>` | [`QueueStatus::ReleaseRejected`] |
//!
//! The queued status answers the new order on the session that sent it, with its `client_ref`.
//! Every later status of the order goes to every session of the account with `client_ref` 0, so
//! it is matched by `order_id` (then ClOrdID): the queued status again when the release moves,
//! `0` New `accepted` when it is sent (with the ClOrdID it is sent with), and the statuses above.
//! A `Query Orders` snapshot shows a queued order as `A` without any text.
//!
//! Requests the queue refuses are recognised by [`QueueRefusal::parse`].
//!
//! Parsing is tolerant: a text that does not follow the grammar gives `None`, never a panic,
//! and unknown `key=value` words of a queued text are skipped.

use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveDateTime, Timelike};

use kunlun_common::error::RejectCode;
use kunlun_common::order_types::OrdStatus;
use kunlun_common::wire::client::OrderStatus;

/// First word of the text of a queued status.
pub const QUEUED_WORD: &str = "queued";
/// Last word of the text of a queued status after an amendment.
pub const REPLACED_WORD: &str = "replaced";
/// Text of the status of an order canceled in the queue.
pub const CANCELED_IN_QUEUE_TEXT: &str = "canceled in queue";
/// Prefix of the text of the status of an order that expired in the queue.
pub const EXPIRED_IN_QUEUE_PREFIX: &str = "expired in queue";
/// Prefix of the text of the status of an order rejected when it was sent.
pub const RELEASE_REJECT_PREFIX: &str = "release: ";

/// Reason of an order whose session ended before it could be sent.
pub const EXPIRY_NOT_RELEASED_IN_WINDOW: &str = "not_released_in_window";
/// Reason of an order for which no trading session within the queue's horizon was found.
pub const EXPIRY_NO_RELEASE_WINDOW: &str = "no_release_window";
/// Reason of an order set to expired by the operator.
pub const EXPIRY_OPERATOR: &str = "operator";

/// When a queued order is sent, from the text of its queued status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueuedInfo {
    /// When the order is sent, in the market's local time with its offset
    pub release_at: DateTime<FixedOffset>,
    /// Trading day the order belongs to (`YYYYMMDD`)
    pub day: u32,
    /// Whether the status follows an amendment of the queued order (its amended price or
    /// quantity is read with `Query Order`)
    pub replaced: bool,
}

impl QueuedInfo {
    /// The release of a queued status: `ord_status` PendingNew (`A`) and a queued text.
    pub fn parse(status: &OrderStatus) -> Option<Self> {
        if status.ord_status != OrdStatus::PendingNew {
            return None;
        }
        Self::parse_text(&status.text)
    }

    /// The release of a text `queued release_at=<RFC 3339> day=<YYYYMMDD>[ replaced]`.
    pub fn parse_text(text: &str) -> Option<Self> {
        let mut words = text.split_whitespace();
        if words.next()? != QUEUED_WORD {
            return None;
        }
        let (mut release_at, mut day, mut replaced) = (None, None, false);
        for word in words {
            match word.split_once('=') {
                Some(("release_at", v)) => {
                    release_at = DateTime::parse_from_rfc3339(v).ok();
                }
                Some(("day", v)) => {
                    let digits = v.len() == 8 && v.bytes().all(|b| b.is_ascii_digit());
                    day = (digits && NaiveDate::parse_from_str(v, "%Y%m%d").is_ok())
                        .then(|| v.parse().ok())
                        .flatten();
                }
                Some(_) => {}
                None if word == REPLACED_WORD => {
                    replaced = true;
                }
                None => {}
            }
        }
        Some(Self {
            release_at: release_at?,
            day: day?,
            replaced,
        })
    }

    /// The release in the market's local time, without the offset.
    pub fn release_local(&self) -> NaiveDateTime {
        self.release_at.naive_local()
    }

    /// `M/D HH:MM` in the market's local time, as `11/5 09:29`.
    pub fn short_time(&self) -> String {
        let t = self.release_local();
        format!("{}/{} {:02}:{:02}", t.month(), t.day(), t.hour(), t.minute())
    }

    /// `YYYY-MM-DD HH:MM:SS +HH:MM` in the market's local time, as `2026-11-05 09:29:00 +08:00`.
    pub fn full_time(&self) -> String {
        self.release_at.format("%Y-%m-%d %H:%M:%S %:z").to_string()
    }
}

/// A status of an order of the off-hours queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueStatus {
    /// Waiting to be sent (`A`)
    Queued(QueuedInfo),
    /// Canceled while waiting (`4`); no execution report follows
    CanceledInQueue,
    /// Not sent within its trading session, or set to expired (`C`)
    ExpiredInQueue {
        /// Reason, such as [`EXPIRY_NOT_RELEASED_IN_WINDOW`]; empty when the text names none
        reason: String,
    },
    /// Rejected when it was sent (`8`, with the reject code of the status)
    ReleaseRejected {
        /// The rejection's server text
        reason: String,
    },
}

impl QueueStatus {
    /// The queue status an [`OrderStatus`] reports; `None` for any other status.
    pub fn parse(status: &OrderStatus) -> Option<Self> {
        let text = status.text.as_str();
        match status.ord_status {
            OrdStatus::PendingNew => QueuedInfo::parse_text(text).map(QueueStatus::Queued),
            OrdStatus::Canceled if text == CANCELED_IN_QUEUE_TEXT => Some(QueueStatus::CanceledInQueue),
            OrdStatus::Expired => {
                let rest = text.strip_prefix(EXPIRED_IN_QUEUE_PREFIX)?;
                if !(rest.is_empty() || rest.starts_with(':')) {
                    return None;
                }
                let reason = rest.trim_start_matches(':').trim().to_string();
                Some(QueueStatus::ExpiredInQueue { reason })
            }
            OrdStatus::Rejected => text
                .strip_prefix(RELEASE_REJECT_PREFIX)
                .map(|r| QueueStatus::ReleaseRejected {
                    reason: r.trim().to_string(),
                }),
            _ => None,
        }
    }

    /// Whether the order is closed by this status.
    pub fn is_terminal(&self) -> bool {
        !matches!(self, QueueStatus::Queued(_))
    }
}

/// A request the off-hours queue refused, from the code and text of the `OrderStatus` or
/// `Reject` that answered it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QueueRefusal {
    /// 5009: outside trading hours only day limit orders are queued
    NotQueueable,
    /// 5009: the next trading session is beyond the queue's horizon
    BeyondHorizon,
    /// 6001: the queue holds as many orders as it may
    QueueFull,
    /// 6000: the cancel or replace came while the order was being sent; try again
    BeingReleased,
}

impl QueueRefusal {
    /// Every refusal.
    pub const ALL: [QueueRefusal; 4] = [
        QueueRefusal::NotQueueable,
        QueueRefusal::BeyondHorizon,
        QueueRefusal::QueueFull,
        QueueRefusal::BeingReleased,
    ];

    /// The refusal a reject `code` with `text` stands for; `None` for any other rejection.
    pub fn parse(code: u16, text: &str) -> Option<Self> {
        let text = text.trim();
        match RejectCode::from_u16(code)? {
            RejectCode::MarketHalted if text.starts_with("market closed: only day limit orders") => {
                Some(QueueRefusal::NotQueueable)
            }
            RejectCode::MarketHalted if text.starts_with("market closed: next release beyond") => {
                Some(QueueRefusal::BeyondHorizon)
            }
            RejectCode::RateLimited if text.starts_with("queue full") => Some(QueueRefusal::QueueFull),
            RejectCode::ServiceNotReady if text.starts_with("order is being released") => {
                Some(QueueRefusal::BeingReleased)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::account_id::FullAccount;

    fn status(ord_status: OrdStatus, text: &str) -> OrderStatus {
        let full_account: FullAccount = "A0010000001".parse().unwrap();
        OrderStatus {
            full_account,
            order_id: 70_000,
            client_order_id: "Nrcrr9idbTdz".into(),
            client_ref: 0,
            ord_status,
            reject_code: 0,
            ts_us: 1,
            text: text.into(),
        }
    }

    #[test]
    fn a_queued_text_gives_its_release_and_day() {
        let s = status(
            OrdStatus::PendingNew,
            "queued release_at=2026-11-05T09:29:00+08:00 day=20261105",
        );
        let q = QueuedInfo::parse(&s).unwrap();
        assert_eq!((q.day, q.replaced), (20_261_105, false));
        assert_eq!(q.release_at.to_rfc3339(), "2026-11-05T09:29:00+08:00");
        assert_eq!(q.short_time(), "11/5 09:29");
        assert_eq!(q.full_time(), "2026-11-05 09:29:00 +08:00");
        assert_eq!(q.release_local().to_string(), "2026-11-05 09:29:00");
        assert_eq!(QueueStatus::parse(&s), Some(QueueStatus::Queued(q)));
        // An amendment, an unknown word, and a release in another month.
        let q =
            QueuedInfo::parse_text("queued release_at=2026-10-08T09:29:00+08:00 day=20261008 seq=4 replaced").unwrap();
        assert_eq!(
            (q.day, q.replaced, q.short_time()),
            (20_261_008, true, "10/8 09:29".to_string())
        );
        // The same text on another status is not a queued status.
        assert_eq!(
            QueuedInfo::parse(&status(
                OrdStatus::New,
                "queued release_at=2026-11-05T09:29:00+08:00 day=20261105"
            )),
            None
        );
    }

    #[test]
    fn malformed_queued_texts_give_none() {
        for text in [
            "",
            "queued",
            "accepted",
            "queued day=20261105",
            "queued release_at=2026-11-05T09:29:00+08:00",
            "queued release_at=tomorrow day=20261105",
            "queued release_at=2026-11-05T09:29:00 day=20261105",
            "queued release_at=2026-11-05T09:29:00+08:00 day=2026115",
            "queued release_at=2026-11-05T09:29:00+08:00 day=20261341",
            "queued release_at=2026-11-05T09:29:00+08:00 day=+0261105",
            "queuedrelease_at=2026-11-05T09:29:00+08:00 day=20261105",
            "Queued release_at=2026-11-05T09:29:00+08:00 day=20261105",
            "queued release_at==2026 day==",
            "queued \u{7f} release_at=\u{1F600} day=\u{00e9}",
        ] {
            assert_eq!(QueuedInfo::parse_text(text), None, "{text:?}");
            assert_eq!(
                QueueStatus::parse(&status(OrdStatus::PendingNew, text)),
                None,
                "{text:?}"
            );
        }
    }

    #[test]
    fn closing_statuses_are_recognised_by_status_and_text() {
        assert_eq!(
            QueueStatus::parse(&status(OrdStatus::Canceled, "canceled in queue")),
            Some(QueueStatus::CanceledInQueue)
        );
        assert_eq!(QueueStatus::parse(&status(OrdStatus::Canceled, "canceled")), None);
        let expired =
            QueueStatus::parse(&status(OrdStatus::Expired, "expired in queue: not_released_in_window")).unwrap();
        assert_eq!(
            expired,
            QueueStatus::ExpiredInQueue {
                reason: EXPIRY_NOT_RELEASED_IN_WINDOW.into()
            }
        );
        assert!(expired.is_terminal());
        assert_eq!(
            QueueStatus::parse(&status(OrdStatus::Expired, "expired in queue")),
            Some(QueueStatus::ExpiredInQueue { reason: String::new() })
        );
        assert_eq!(
            QueueStatus::parse(&status(OrdStatus::Expired, "expired in queueing")),
            None
        );
        assert_eq!(QueueStatus::parse(&status(OrdStatus::Expired, "expired")), None);
        let rejected = QueueStatus::parse(&status(OrdStatus::Rejected, "release: 601318 not allowed")).unwrap();
        assert_eq!(
            rejected,
            QueueStatus::ReleaseRejected {
                reason: "601318 not allowed".into()
            }
        );
        assert_eq!(
            QueueStatus::parse(&status(OrdStatus::Rejected, "qty 150 is not a multiple of lot 100")),
            None
        );
        assert_eq!(QueueStatus::parse(&status(OrdStatus::New, "accepted")), None);
        assert_eq!(
            QueueStatus::parse(&status(OrdStatus::Canceled, "expired in queue: operator")),
            None,
            "the status decides"
        );
    }

    #[test]
    fn refusals_need_their_code_and_text() {
        let cases = [
            (
                5009,
                "market closed: only day limit orders are queued",
                Some(QueueRefusal::NotQueueable),
            ),
            (
                5009,
                "market closed: next release beyond queue horizon",
                Some(QueueRefusal::BeyondHorizon),
            ),
            (
                6001,
                "queue full: 200 orders queued for account A0010000001",
                Some(QueueRefusal::QueueFull),
            ),
            (
                6000,
                "order is being released; retry",
                Some(QueueRefusal::BeingReleased),
            ),
            (5009, "market cna halted", None),
            (6001, "order rate limit exceeded", None),
            (5009, "queue full", None),
            (4242, "queue full", None),
            (0, "", None),
        ];
        for (code, text, expected) in cases {
            assert_eq!(QueueRefusal::parse(code, text), expected, "{code} {text:?}");
        }
    }
}
