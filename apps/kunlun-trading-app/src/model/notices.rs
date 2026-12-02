//! Notifications: rejects, rejected orders, cancel rejects, what the account service's
//! off-hours queue did with an order (queued, canceled or expired in the queue, rejected when it
//! was sent), server notices, system announcements and their early ends, a task assigned to the
//! account or finished, and connection problems, each linked to its order where one is known; and
//! what an update of the App did, which stays when the session's notices are cleared.
//!
//! A notice stores codes, not text: the interface describes the code in the current
//! language and keeps the English server text as a detail. A system announcement keeps its texts
//! of both languages, shown in the current one. A notice also keeps what the order list
//! said about its order when it came ([`Notice::order`]), so the notice keeps naming the order
//! when the order list changes later.
//!
//! [`csv`] writes a table as comma-separated values (RFC 4180): one record per line, each
//! line ended by CRLF, and a field that holds a comma, a double quote or a line break enclosed
//! in double quotes, its double quotes doubled.

use std::borrow::Cow;
use std::collections::VecDeque;

use kunlun_client::{Announcement, DisconnectReason, Market, QueueStatus};

use super::orders::OrderBrief;
use super::tasks::TaskNotice;

/// Notices kept in memory.
pub const MAX_NOTICES: usize = 1_000;

/// What happened.
#[derive(Debug, Clone)]
pub enum NoticeKind {
    /// A `Reject` of an upstream message
    Reject {
        /// `RejectCode` value
        code: u16,
        /// Message type of the rejected message
        ref_msg_type: u8,
    },
    /// An `OrderStatus` with a reject code
    OrderRejected {
        /// `RejectCode` value
        code: u16,
    },
    /// An execution report with 150=8
    ExecRejected {
        /// Reject code found at the start of Tag 58
        code: Option<u16>,
    },
    /// A 35=9 cancel reject
    CancelRejected {
        /// The rejected request was a replace (434=2) rather than a cancel
        replace: bool,
        /// Reject code found at the start of Tag 58
        code: Option<u16>,
    },
    /// An `OrderStatus` of an order of the account service's off-hours queue
    Queue {
        /// What the status reports
        status: QueueStatus,
        /// `RejectCode` value of a rejection when the order was sent; 0 otherwise
        code: u16,
    },
    /// A server `Notification`
    Server {
        /// `NotificationKind` value
        kind: u16,
        /// Market concerned
        market: Option<Market>,
    },
    /// A system announcement (notification kind 8) as it arrived, new or a later revision, or its
    /// early end ([`crate::model::announcements`]); its texts in both languages
    Announcement(Box<Announcement>),
    /// A downstream frame the SDK could not decode
    Undecodable {
        /// Message type byte
        msg_type: u8,
    },
    /// A task was assigned to the account or reached a final status
    Task(TaskNotice),
    /// The logged-in connection ended
    Disconnected(DisconnectReason),
    /// What an update of the App did
    Update(UpdateNotice),
}

/// What an update of the App did, told at the start of the version that runs afterwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateNotice {
    /// The App was updated
    Updated {
        /// The version replaced
        from: String,
        /// The version running
        to: String,
    },
    /// The update failed and the previous version was put back
    RolledBack {
        /// The version restored and running
        from: String,
        /// The version that failed; `?` when unknown
        to: String,
        /// Why, a reason of the apply step (`new_version_exited`)
        reason: String,
    },
}

/// Reject code at the start of a FIX Tag 58 text, such as `K5002 unknown_market ...`.
pub fn code_in_fix_text(text: &str) -> Option<u16> {
    let rest = text.strip_prefix('K')?;
    let digits = rest.get(..4)?;
    let tail = &rest[4..];
    if !digits.bytes().all(|b| b.is_ascii_digit()) || !(tail.is_empty() || tail.starts_with(' ')) {
        return None;
    }
    digits.parse().ok()
}

/// One notification.
#[derive(Debug, Clone)]
pub struct Notice {
    /// Time (unix microseconds)
    pub ts_us: u64,
    /// What happened
    pub kind: NoticeKind,
    /// Server ClOrdID shown with the order: tag 11 of a report, the order's own otherwise
    pub client_order_id: Option<String>,
    /// Order concerned, when known
    pub order_id: Option<u64>,
    /// `client_ref` of the request sent from this window that the message answers
    pub client_ref: Option<u32>,
    /// The order as the order list had it when the notice came: the listed order with the
    /// notice's ClOrdID, its `order_id`, or of the request its `client_ref` names; `None` when
    /// none is known
    pub order: Option<OrderBrief>,
    /// English server text or error detail
    pub detail: String,
}

impl Notice {
    /// The numbers known for the notice besides the ClOrdID, as `<order_id_label> N /
    /// <client_ref_label> N`; `None` when there is none.
    pub fn refs(&self, order_id_label: &str, client_ref_label: &str) -> Option<String> {
        let order_id = self.order_id.map(|id| format!("{order_id_label} {id}"));
        let client_ref = self.client_ref.map(|r| format!("{client_ref_label} {r}"));
        let refs: Vec<String> = [order_id, client_ref].into_iter().flatten().collect();
        (!refs.is_empty()).then(|| refs.join(" / "))
    }
}

/// `field` as a CSV field: enclosed in double quotes, its double quotes doubled, when it holds a
/// comma, a double quote, a carriage return or a line feed; as it is otherwise.
pub fn csv_field(field: &str) -> Cow<'_, str> {
    if field.contains([',', '"', '\r', '\n']) {
        Cow::Owned(format!("\"{}\"", field.replace('"', "\"\"")))
    } else {
        Cow::Borrowed(field)
    }
}

/// Appends one CSV record of `fields` to `out`, ended by CRLF.
fn csv_line<'a>(out: &mut String, fields: impl Iterator<Item = &'a str>) {
    let fields: Vec<Cow<'a, str>> = fields.map(csv_field).collect();
    out.push_str(&fields.join(","));
    out.push_str("\r\n");
}

/// `header` and `rows` as CSV: one line per record, the header first, every line ended by CRLF.
pub fn csv<S: AsRef<str>>(header: &[&str], rows: &[Vec<S>]) -> String {
    let mut out = String::new();
    csv_line(&mut out, header.iter().copied());
    for row in rows {
        csv_line(&mut out, row.iter().map(AsRef::as_ref));
    }
    out
}

/// Notification list, newest last, with an unread counter.
#[derive(Debug, Default)]
pub struct Notices {
    items: VecDeque<Notice>,
    unread: usize,
}

impl Notices {
    /// Adds a notice.
    pub fn push(&mut self, notice: Notice) {
        if self.items.len() == MAX_NOTICES {
            self.items.pop_front();
        }
        self.items.push_back(notice);
        self.unread += 1;
    }

    /// Notices, newest first.
    pub fn newest_first(&self) -> impl Iterator<Item = &Notice> {
        self.items.iter().rev()
    }

    /// Whether there is no notice.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Notices added since [`Notices::mark_read`].
    pub fn unread(&self) -> usize {
        self.unread
    }

    /// Resets the unread counter.
    pub fn mark_read(&mut self) {
        self.unread = 0;
    }

    /// Removes the notices of the session: every notice but those about an update of the App.
    pub fn clear(&mut self) {
        self.items.retain(|n| matches!(n.kind, NoticeKind::Update(_)));
        self.unread = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_unread_and_lists_newest_first() {
        let mut n = Notices::default();
        for code in [6001u16, 3005] {
            n.push(Notice {
                ts_us: u64::from(code),
                kind: NoticeKind::Reject {
                    code,
                    ref_msg_type: 0x10,
                },
                client_order_id: None,
                order_id: None,
                client_ref: Some(u32::from(code)),
                order: None,
                detail: "rate limited".into(),
            });
        }
        assert_eq!(n.unread(), 2);
        assert_eq!(n.newest_first().next().unwrap().client_ref, Some(3005));
        n.mark_read();
        assert_eq!(n.unread(), 0);
        assert_eq!(n.newest_first().count(), 2);
        n.clear();
        assert!(n.is_empty());
    }

    #[test]
    fn refs_list_the_numbers_besides_the_clordid() {
        let mut n = Notice {
            ts_us: 0,
            kind: NoticeKind::OrderRejected { code: 5005 },
            client_order_id: Some("Nrcrr9idbTdz".into()),
            order_id: None,
            client_ref: None,
            order: None,
            detail: String::new(),
        };
        assert_eq!(n.refs("order_id", "client_ref"), None);
        n.client_ref = Some(4);
        assert_eq!(n.refs("order_id", "client_ref").as_deref(), Some("client_ref 4"));
        n.order_id = Some(9);
        assert_eq!(n.refs("委托号", "请求序号").as_deref(), Some("委托号 9 / 请求序号 4"));
    }

    #[test]
    fn csv_quotes_only_the_fields_that_need_it() {
        assert_eq!(csv_field("K5009 market_halted"), "K5009 market_halted");
        assert_eq!(csv_field("a,b"), "\"a,b\"");
        assert_eq!(csv_field("say \"no\""), "\"say \"\"no\"\"\"");
        assert_eq!(csv_field("two\nlines"), "\"two\nlines\"");
        assert_eq!(csv_field("cr\r"), "\"cr\r\"");
        assert_eq!(csv_field(""), "");
        assert_eq!(
            csv_field("委托被订单服务拒绝：[5009] 该市场已暂停接受委托"),
            "委托被订单服务拒绝：[5009] 该市场已暂停接受委托"
        );
        assert!(matches!(csv_field("plain"), Cow::Borrowed(_)));
    }

    #[test]
    fn csv_has_the_header_then_one_crlf_line_per_row() {
        let rows = vec![
            vec!["2026-11-04 08:46:07.204", "Order rejected: [5009] halted, for now", ""],
            vec!["t", "x \"y\"", "a\r\nb"],
        ];
        assert_eq!(
            csv(&["Time", "Message", "Server text"], &rows),
            "Time,Message,Server text\r\n2026-11-04 08:46:07.204,\"Order rejected: [5009] halted, for now\",\r\nt,\"x \"\"y\"\"\",\"a\r\nb\"\r\n"
        );
        // Chinese column names are written as they are; without rows only the header is left.
        assert_eq!(
            csv::<String>(&["时间", "消息", "委托编号"], &[]),
            "时间,消息,委托编号\r\n"
        );
    }

    #[test]
    fn reject_codes_are_read_from_fix_text() {
        assert_eq!(code_in_fix_text("K5002 unknown_market: no route"), Some(5002));
        assert_eq!(code_in_fix_text("K3005"), Some(3005));
        assert_eq!(code_in_fix_text("K30051 x"), None);
        assert_eq!(code_in_fix_text("too late to cancel"), None);
        assert_eq!(code_in_fix_text("K12"), None);
    }
}
