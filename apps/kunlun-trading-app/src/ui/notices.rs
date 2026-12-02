//! Notifications, newest first, in four columns under centred headers ([`super::header_row`]), each
//! but the message hidden when `设置` above the table ticks it off ([`super::columns`]):
//!
//! - the time;
//! - the message: what happened and, after a colon (`：` in Chinese), the code in brackets and
//!   its localised description (`委托被订单服务拒绝：[5009] 该市场已暂停接受委托`); every notice
//!   that has a code shows it there. A refusal of the off-hours queue is described as such
//!   (`委托被拒绝：[5009] 非交易时段只接受当日有效的限价委托`); what the queue did with an order
//!   names when it is sent or why it ended (`中台收单：11/5 09:29 送出`, `已在中台撤单`,
//!   `中台委托已失效：未能在交易时段内送出`, `开盘送出失败：[5010] 风控拒绝`). A refusal of risk
//!   control names its figures as the SDK reads them from the server's text
//!   (`委托被拒绝：[5016] 超过库存上限（600519）：上限 3,000 股，目前 2,300 股，在途买入 300 股，本单 800 股`).
//!   A task newly assigned or finished names the task's symbol as `名称 (代码)`, with the task's
//!   name or else the instrument master's (`新任务：贵州茅台 (600519)`, `任务达成：贵州茅台 (600519)`),
//!   the code alone without either (`任务未达成：600519`). A system announcement shows its tag and
//!   whole text in the interface language, the other language when it has none
//!   (`【公告】系统维护升级中，预计 5 分钟后恢复。`), wrapped at [`ANNOUNCE_WRAP_WIDTH`], its early end
//!   as such (`【公告】已结束：…`), timed at its start (its end when it arrives), coloured by its
//!   severity (`info` like a new task, `warning` and above as a warning, `critical` in bold, an end
//!   grey). Hovering a message shows the server's English text, for a task its number, revision
//!   and status, for an announcement its code, category and severity and when it is expected to
//!   end;
//! - the ClOrdID of the order concerned; hovering it shows the `order_id` and the `client_ref` of
//!   the request the notice answers, when known;
//! - the order as its summary line ([`super::order_summary`], the side in its colour, the symbol
//!   with the name the instrument master gave it), as the order list had it when the notice came
//!   ([`Notice::order`]); empty when no order is known.
//!
//! **Copy all** puts the whole table on the clipboard as CSV ([`crate::model::notices::csv`]): a
//! header of the column names in the interface language, the rows in the order shown, and two
//! more columns, the code with its name (`5009 market_halted`, `A1001 maintenance_upgrade`) and the
//! server's text (an announcement's JSON as it arrived), so nothing shown on hover is lost; the
//! columns hidden are copied too. A cell without a value is empty. For a few seconds a note next to the button says how many rows were
//! copied.

use egui::Color32;
use egui::{Align, Button, Grid, Id, Label, Layout, RichText, ScrollArea, Ui};
use kunlun_client::common::wire::client::MsgType;
use kunlun_client::i18n::{describe_expiry_reason, describe_notification_kind, describe_reject_code};
use kunlun_client::{Announcement, AnnouncementSeverity, Describe, Lang, QueueRefusal, QueueStatus, RiskRefusal};

use super::announce_banner::{tag, until};
use super::columns::{settings_button, Group};
use super::order_summary::{self, terms};
use super::{code_label, header_row, hint, side};
use crate::app::TradingApp;
use crate::i18n::Texts;
use crate::model::columns::{pick, Table, NOTICE_COLUMNS};
use crate::model::notices::{code_in_fix_text, csv, Notice, NoticeKind, Notices, UpdateNotice};
use crate::model::tasks::{TaskNotice, TaskNoticeKind};
use crate::model::timefmt::{date_time, now_us};
use crate::theme;

/// Seconds the note about a copy stays next to the button.
const COPIED_NOTE_S: f64 = 3.0;

/// Width at which an announcement's text wraps in the message column, in points.
pub(crate) const ANNOUNCE_WRAP_WIDTH: f32 = 720.0;

/// Label of an upstream message type, for rejects.
fn msg_type_label(t: &Texts, msg_type: u8) -> &'static str {
    match MsgType::from_u8(msg_type) {
        Some(MsgType::NewOrder) => t.msg_new_order,
        Some(MsgType::Cancel) => t.response_cancel,
        Some(MsgType::Replace) => t.response_replace,
        Some(MsgType::Query) => t.msg_query,
        Some(MsgType::TargetSet) => t.msg_target,
        Some(MsgType::MarketSubscribe | MsgType::MarketUnsubscribe) => t.msg_market,
        Some(MsgType::BarsRequest) => t.msg_bars,
        _ => t.msg_other,
    }
}

/// The description of a rejection with `code` and the server's text `detail`: a refusal of risk
/// control with its figures ([`RiskRefusal::describe`]), a refusal of the off-hours queue, or the
/// code's description. A FIX text (`K5016 …`) is not read as a risk refusal.
pub(crate) fn rejection_text(lang: Lang, code: u16, detail: &str) -> String {
    let risk = (code_in_fix_text(detail).is_none())
        .then(|| RiskRefusal::parse(code, detail))
        .flatten();
    if let Some(r) = risk {
        return r.describe(lang);
    }
    QueueRefusal::parse(code, detail)
        .map_or_else(|| describe_reject_code(code, lang), |r| r.describe(lang))
        .to_string()
}

/// The message of a notice: what happened, followed after the language's colon by the code in
/// brackets and its description when there is either (`委托被订单服务拒绝：[5009]
/// 该市场已暂停接受委托`, `A message could not be decoded: [0x1F]`); and the code with its name
/// for the CSV (`5009 market_halted`, `0x1F`), empty without a code.
pub(crate) fn message(t: &Texts, lang: Lang, n: &Notice) -> (String, String) {
    // (code in brackets, description, code with its name); a refusal of risk control names its
    // figures, a refusal of the off-hours queue says why the queue did not take the request.
    let rejected = |c: u16| (Some(c.to_string()), rejection_text(lang, c, &n.detail), code_label(c));
    // Reports of the order service carry a FIX text, never a refusal of risk control.
    let reported = |c: u16| {
        (
            Some(c.to_string()),
            describe_reject_code(c, lang).to_string(),
            code_label(c),
        )
    };
    let none = || (None, String::new(), String::new());
    let (title, (bracket, description, code)) = match &n.kind {
        NoticeKind::Reject { code, ref_msg_type } => (
            format!("{} / {}", t.notice_reject, msg_type_label(t, *ref_msg_type)),
            rejected(*code),
        ),
        NoticeKind::OrderRejected { code } => (t.notice_order_rejected.to_string(), rejected(*code)),
        NoticeKind::ExecRejected { code } => (t.notice_exec_rejected.to_string(), code.map_or_else(none, reported)),
        NoticeKind::CancelRejected { replace, code } => {
            let title = if *replace {
                t.notice_replace_rejected
            } else {
                t.notice_cancel_rejected
            };
            (title.to_string(), code.map_or_else(none, reported))
        }
        NoticeKind::Queue { status, code } => {
            let title = status.describe(lang).to_string();
            let body = match status {
                QueueStatus::Queued(q) => (
                    None,
                    t.notice_release_at.replace("{time}", &q.short_time()),
                    String::new(),
                ),
                QueueStatus::CanceledInQueue => none(),
                QueueStatus::ExpiredInQueue { reason } => {
                    (None, describe_expiry_reason(reason, lang).to_string(), String::new())
                }
                QueueStatus::ReleaseRejected { .. } if *code != 0 => rejected(*code),
                QueueStatus::ReleaseRejected { .. } => none(),
            };
            (title, body)
        }
        NoticeKind::Server { kind, market } => {
            let mut title = describe_notification_kind(*kind, lang).to_string();
            if let Some(m) = market {
                title = format!("{title} / {}: {}", t.notice_market, m.describe(lang));
            }
            (title, none())
        }
        // The text says it all; the code goes to the CSV only.
        NoticeKind::Announcement(a) => (
            announcement_text(t, lang, a),
            (None, String::new(), announcement_code(a)),
        ),
        NoticeKind::Undecodable { msg_type } => {
            let hex = format!("0x{msg_type:02X}");
            (
                t.notice_undecodable.to_string(),
                (Some(hex.clone()), String::new(), hex),
            )
        }
        NoticeKind::Task(task) => (task_text(t, task), none()),
        NoticeKind::Disconnected(reason) => (
            t.notice_disconnected.to_string(),
            (None, reason.describe(lang).to_string(), String::new()),
        ),
        NoticeKind::Update(update) => (update_text(t, update), none()),
    };
    let body: Vec<String> = [
        bracket.map(|b| format!("[{b}]")),
        Some(description).filter(|d| !d.is_empty()),
    ]
    .into_iter()
    .flatten()
    .collect();
    let message = if body.is_empty() {
        title
    } else {
        format!("{title}{}{}", t.colon, body.join(" "))
    };
    (message, code)
}

/// The message of a system announcement: the tag and the whole text in `lang`, else in the other
/// language (`【公告】系统维护升级中，预计 5 分钟后恢复。`, `[Announcement] System maintenance …`); an
/// early end says so (`【公告】已结束：系统维护升级中…`).
pub(crate) fn announcement_text(t: &Texts, lang: Lang, a: &Announcement) -> String {
    let tag = tag(t, lang);
    if a.is_ended() {
        format!("{tag}{}{}{}", t.announce_ended, t.colon, a.text(lang))
    } else {
        format!("{tag}{}", a.text(lang))
    }
}

/// The code of an announcement with its slug, for the CSV: `A1001 maintenance_upgrade`.
pub(crate) fn announcement_code(a: &Announcement) -> String {
    if a.slug.is_empty() {
        a.code_text()
    } else {
        format!("{} {}", a.code_text(), a.slug)
    }
}

/// The hover of an announcement's message: its code with its category and severity
/// (`A1001 维护 / 注意`) and, unless instant or ended, when it is expected to end, times in `tz`.
pub(crate) fn announcement_hover(t: &Texts, lang: Lang, tz: &str, a: &Announcement, now_us: u64) -> String {
    let mut lines = vec![format!(
        "{} {} / {}",
        a.code_text(),
        a.cat.describe(lang),
        a.sev.describe(lang)
    )];
    if let Some(end) = until(t, tz, a, now_us).filter(|_| !a.is_ended()) {
        lines.push(end);
    }
    lines.join("\n")
}

/// The message of a task notice: `新任务：贵州茅台 (600519)`, `任务达成：贵州茅台 (600519)`,
/// `任务未达成：600519` (the code alone without a name).
pub(crate) fn task_text(t: &Texts, n: &TaskNotice) -> String {
    let text = match n.kind {
        TaskNoticeKind::Assigned => t.task_notice_new,
        TaskNoticeKind::Ended(kunlun_client::TaskStatus::Achieved) => t.task_notice_achieved,
        TaskNoticeKind::Ended(_) => t.task_notice_missed,
    };
    text.replace("{symbol}", &n.label())
}

/// The message of an update notice: `已从 0.0.1 更新到 0.0.2`, or the failed update with the
/// version restored and why.
pub(crate) fn update_text(t: &Texts, update: &UpdateNotice) -> String {
    match update {
        UpdateNotice::Updated { from, to } => t.update_updated.replace("{from}", from).replace("{to}", to),
        UpdateNotice::RolledBack { from, to, reason } => t
            .update_rolled_back
            .replace("{to}", to)
            .replace("{from}", from)
            .replace("{reason}", &reason_text(t, reason)),
    }
}

/// Why an update was rolled back, from a reason of the apply step; a reason this version does not
/// know is shown as it is.
pub(crate) fn reason_text(t: &Texts, reason: &str) -> String {
    use crate::update::apply::{
        REASON_EXITED, REASON_FILES, REASON_INTERRUPTED, REASON_LOCK, REASON_NOT_CONFIRMED, REASON_OLD_APP,
        REASON_START, REASON_VERIFY,
    };
    match reason {
        REASON_OLD_APP => t.update_reason_old_app.to_string(),
        REASON_VERIFY => t.update_reason_verify.to_string(),
        REASON_FILES | REASON_LOCK => t.update_reason_files.to_string(),
        REASON_START => t.update_reason_start.to_string(),
        REASON_EXITED => t.update_reason_exited.to_string(),
        REASON_NOT_CONFIRMED => t.update_reason_timeout.to_string(),
        REASON_INTERRUPTED => t.update_reason_interrupted.to_string(),
        other => other.to_string(),
    }
}

/// Colour of a notice's message: what the queue holds, a task newly assigned and an announcement of
/// `info` in the colour of pending orders, a cancel in the queue and an announcement's early end
/// grey, a finished update and an achieved task green, everything else as a warning.
fn tone(n: &Notice) -> Color32 {
    match &n.kind {
        NoticeKind::Queue {
            status: QueueStatus::Queued(_),
            ..
        } => theme::PENDING,
        NoticeKind::Queue {
            status: QueueStatus::CanceledInQueue,
            ..
        } => theme::HINT,
        NoticeKind::Announcement(a) if a.is_ended() => theme::HINT,
        NoticeKind::Announcement(a) if !a.sev.is_banner() => theme::PENDING,
        NoticeKind::Update(UpdateNotice::Updated { .. }) => theme::OK,
        NoticeKind::Task(TaskNotice {
            kind: TaskNoticeKind::Assigned,
            ..
        }) => theme::PENDING,
        NoticeKind::Task(TaskNotice {
            kind: TaskNoticeKind::Ended(kunlun_client::TaskStatus::Achieved),
            ..
        }) => theme::OK,
        _ => theme::WARN,
    }
}

/// Column names of the CSV in `t`'s language: the table's four, then the code and the server
/// text.
fn csv_header(t: &Texts) -> [&'static str; 6] {
    [
        t.notice_time,
        t.notice_message,
        t.col_client_order_id,
        t.notice_order,
        t.notice_code,
        t.login_server_text,
    ]
}

/// The CSV row of a notice: its cells as the table shows them, then its code and the server's
/// text; a cell without a value is empty.
fn csv_row(t: &Texts, lang: Lang, tz: &str, n: &Notice) -> Vec<String> {
    let (message, code) = message(t, lang, n);
    let order = n
        .order
        .as_ref()
        .map(|o| order_summary::text(lang, o))
        .unwrap_or_default();
    vec![
        date_time(n.ts_us, tz),
        message,
        n.client_order_id.clone().unwrap_or_default(),
        order,
        code,
        n.detail.clone(),
    ]
}

/// Every notice as CSV in the order the table shows them, newest first, with the number of
/// rows; times in `tz`.
pub(crate) fn notices_csv(t: &Texts, lang: Lang, tz: &str, notices: &Notices) -> (String, usize) {
    let rows: Vec<Vec<String>> = notices.newest_first().map(|n| csv_row(t, lang, tz, n)).collect();
    (csv(&csv_header(t), &rows), rows.len())
}

/// Draws the notifications tab: the `设置` button ([`super::columns`]) and **Copy all** above the
/// table, which has the columns it is set to show; **Copy all** copies every column.
pub fn show(app: &mut TradingApp, ui: &mut Ui) {
    let t = app.t();
    let headers = csv_header(t);
    let hidden = &mut app.hidden_columns;
    let changed = ui
        .horizontal(|ui| {
            settings_button(
                ui,
                t,
                hidden,
                &[Group {
                    table: Table::Notices,
                    title: None,
                    headers: &headers[..4],
                }],
            )
        })
        .inner;
    if changed {
        app.save_columns();
    }
    let app = &*app;
    let shown = app.hidden_columns.mask(Table::Notices, &NOTICE_COLUMNS);
    let lang = app.lang;
    let tz = app.cfg.tz.as_str();
    let note = Id::new("notices_copied");
    let now = ui.input(|i| i.time);
    let now_us = now_us();
    ui.horizontal(|ui| {
        if ui
            .add_enabled(!app.notices.is_empty(), Button::new(t.notice_copy_all))
            .clicked()
        {
            let (text, rows) = notices_csv(t, lang, tz, &app.notices);
            tracing::info!("gui.app: notices.copied rows={rows} bytes={}", text.len());
            ui.ctx().copy_text(text);
            ui.data_mut(|d| d.insert_temp(note, (rows, now)));
        }
        if let Some((rows, at)) = ui.data(|d| d.get_temp::<(usize, f64)>(note)) {
            let left = at + COPIED_NOTE_S - now;
            if left > 0.0 {
                hint(ui, t.notice_copied.replace("{n}", &rows.to_string()));
                ui.ctx().request_repaint_after_secs(left as f32);
            }
        }
    });
    if app.notices.is_empty() {
        hint(ui, t.notice_empty);
        return;
    }
    ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
        Grid::new("notices").striped(true).spacing([12.0, 4.0]).show(ui, |ui| {
            header_row(ui, &pick(&headers[..4], &shown), &[]);
            for n in app.notices.newest_first() {
                if shown[0] {
                    ui.monospace(date_time(n.ts_us, tz));
                }
                let text = RichText::new(message(t, lang, n).0).color(tone(n));
                match &n.kind {
                    _ if !shown[1] => {}
                    NoticeKind::Announcement(a) => {
                        // The whole text, wrapped, in a column of its own width at most.
                        let text = if a.sev == AnnouncementSeverity::Critical && !a.is_ended() {
                            text.strong()
                        } else {
                            text
                        };
                        let size = egui::vec2(ANNOUNCE_WRAP_WIDTH, 0.0);
                        let label = ui
                            .allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
                                ui.add(Label::new(text).wrap())
                            })
                            .inner;
                        label.on_hover_text(announcement_hover(t, lang, tz, a, now_us));
                    }
                    _ => {
                        let label = ui.label(text);
                        if !n.detail.is_empty() {
                            label.on_hover_text(&n.detail);
                        }
                    }
                }
                if shown[2] {
                    let cl = ui.monospace(n.client_order_id.as_deref().unwrap_or(t.none));
                    if let Some(refs) = n.refs(t.col_order_id, t.client_ref) {
                        cl.on_hover_text(refs);
                    }
                }
                match &n.order {
                    _ if !shown[3] => {}
                    Some(o) => {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            ui.label(side(lang, o.side));
                            ui.label(terms(o));
                        });
                    }
                    None => {
                        ui.label("");
                    }
                }
                ui.end_row();
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use kunlun_client::{DisconnectReason, Market, Price, Side};

    use super::*;
    use crate::i18n::{EN, ZH_CN};
    use crate::model::orders::OrderBrief;

    /// 2026-11-04 08:46:07.204 in Shanghai.
    const TS: u64 = 1_793_753_167_204_000;

    fn notice(kind: NoticeKind) -> Notice {
        Notice {
            ts_us: TS,
            kind,
            client_order_id: None,
            order_id: None,
            client_ref: None,
            order: None,
            detail: String::new(),
        }
    }

    /// The order list's buy order of 3 lots of 600519 at 1457.00.
    fn order() -> OrderBrief {
        OrderBrief {
            market: Some(Market::CnA),
            symbol: "600519".into(),
            name: None,
            side: Some(Side::Buy),
            price: Price::new(145_700, 2),
            qty: 300,
            cum_qty: 0,
        }
    }

    #[test]
    fn the_message_joins_what_happened_and_the_code_in_brackets() {
        let rejected = notice(NoticeKind::ExecRejected { code: Some(5009) });
        assert_eq!(
            message(&ZH_CN, Lang::ZhCn, &rejected),
            (
                "委托被订单服务拒绝：[5009] 该市场已暂停接受委托".to_string(),
                "5009 market_halted".to_string()
            )
        );
        assert_eq!(
            message(&EN, Lang::En, &rejected).0,
            "Order rejected by the order service: [5009] The market has stopped accepting orders"
        );
        let reject = notice(NoticeKind::Reject {
            code: 6001,
            ref_msg_type: MsgType::NewOrder.as_u8(),
        });
        assert_eq!(
            message(&EN, Lang::En, &reject).0,
            format!(
                "Request rejected / New order: [6001] {}",
                describe_reject_code(6001, Lang::En)
            )
        );
        let cancel = notice(NoticeKind::CancelRejected {
            replace: false,
            code: Some(5006),
        });
        assert_eq!(
            message(&ZH_CN, Lang::ZhCn, &cancel),
            (
                format!("删单被拒绝：[5006] {}", describe_reject_code(5006, Lang::ZhCn)),
                "5006 order_not_found".to_string()
            )
        );
        // An unknown code is still shown.
        let unknown = notice(NoticeKind::OrderRejected { code: 4242 });
        assert_eq!(
            message(&EN, Lang::En, &unknown),
            (
                "Order rejected: [4242] Unknown error code".to_string(),
                "4242".to_string()
            )
        );
        // Without a code there are no brackets; a frame that could not be decoded names its type.
        assert_eq!(
            message(&EN, Lang::En, &notice(NoticeKind::ExecRejected { code: None })),
            ("Order rejected by the order service".to_string(), String::new())
        );
        assert_eq!(
            message(&EN, Lang::En, &notice(NoticeKind::Undecodable { msg_type: 0x1F })),
            ("A message could not be decoded: [0x1F]".to_string(), "0x1F".to_string())
        );
        let gone = notice(NoticeKind::Disconnected(DisconnectReason::ServerClosed));
        assert_eq!(
            message(&ZH_CN, Lang::ZhCn, &gone).0,
            format!("连接已断开：{}", DisconnectReason::ServerClosed.describe(Lang::ZhCn))
        );
        let server = notice(NoticeKind::Server { kind: 1, market: None });
        assert_eq!(
            message(&EN, Lang::En, &server),
            (describe_notification_kind(1, Lang::En).to_string(), String::new())
        );
    }

    #[test]
    fn queue_notices_name_the_release_or_why_the_order_ended() {
        let queued = |text: &str| QueueStatus::Queued(kunlun_client::QueuedInfo::parse_text(text).unwrap());
        let at = queued("queued release_at=2026-11-05T09:29:00+08:00 day=20261105");
        let detail = |kind, detail: &str| Notice {
            detail: detail.into(),
            ..notice(kind)
        };
        let n = detail(
            NoticeKind::Queue {
                status: at.clone(),
                code: 0,
            },
            "queued release_at=2026-11-05T09:29:00+08:00 day=20261105",
        );
        assert_eq!(
            message(&ZH_CN, Lang::ZhCn, &n),
            ("中台收单：11/5 09:29 送出".to_string(), String::new())
        );
        assert_eq!(message(&EN, Lang::En, &n).0, "Queued: to be sent at 11/5 09:29");
        assert_eq!(tone(&n), theme::PENDING);
        let amended = queued("queued release_at=2026-11-05T09:29:00+08:00 day=20261105 replaced");
        assert_eq!(
            message(
                &ZH_CN,
                Lang::ZhCn,
                &notice(NoticeKind::Queue {
                    status: amended,
                    code: 0
                })
            )
            .0,
            "中台委托已改单：11/5 09:29 送出"
        );
        let canceled = notice(NoticeKind::Queue {
            status: QueueStatus::CanceledInQueue,
            code: 0,
        });
        assert_eq!(
            message(&ZH_CN, Lang::ZhCn, &canceled),
            ("已在中台撤单".to_string(), String::new())
        );
        assert_eq!(tone(&canceled), theme::HINT);
        let expired = notice(NoticeKind::Queue {
            status: QueueStatus::ExpiredInQueue {
                reason: "not_released_in_window".into(),
            },
            code: 0,
        });
        assert_eq!(
            message(&ZH_CN, Lang::ZhCn, &expired).0,
            "中台委托已失效：未能在交易时段内送出"
        );
        assert_eq!(
            message(&EN, Lang::En, &expired).0,
            "Queued order expired: Not sent within its trading session"
        );
        let rejected = notice(NoticeKind::Queue {
            status: QueueStatus::ReleaseRejected { reason: "risk".into() },
            code: 5010,
        });
        assert_eq!(
            message(&ZH_CN, Lang::ZhCn, &rejected),
            (
                format!("开盘送出失败：[5010] {}", describe_reject_code(5010, Lang::ZhCn)),
                "5010 risk_rejected".to_string()
            )
        );
        assert_eq!(tone(&rejected), theme::WARN);
        assert_ne!(
            message(&ZH_CN, Lang::ZhCn, &rejected).0,
            message(
                &ZH_CN,
                Lang::ZhCn,
                &notice(NoticeKind::ExecRejected { code: Some(5010) })
            )
            .0
        );
        // Refusals of the queue say why; the same code with another text keeps its description.
        let refused = detail(
            NoticeKind::OrderRejected { code: 5009 },
            "market closed: only day limit orders are queued",
        );
        assert_eq!(
            message(&ZH_CN, Lang::ZhCn, &refused).0,
            "委托被拒绝：[5009] 非交易时段只接受当日有效的限价委托"
        );
        let halted = detail(NoticeKind::OrderRejected { code: 5009 }, "market cna halted");
        assert_eq!(
            message(&ZH_CN, Lang::ZhCn, &halted).0,
            "委托被拒绝：[5009] 该市场已暂停接受委托"
        );
        let busy = detail(
            NoticeKind::Reject {
                code: 6000,
                ref_msg_type: MsgType::Cancel.as_u8(),
            },
            "order is being released; retry",
        );
        assert_eq!(
            message(&ZH_CN, Lang::ZhCn, &busy).0,
            "请求被拒绝 / 删单：[6000] 委托正在送出，请稍后再试"
        );
    }

    #[test]
    fn a_refusal_of_risk_control_names_its_figures() {
        let refused = |kind, detail: &str| Notice {
            detail: detail.into(),
            ..notice(kind)
        };
        let above = refused(
            NoticeKind::OrderRejected { code: 5016 },
            "risk: above_upper market=cna symbol=600519 qty=2300 working=300 order=800 upper=3000",
        );
        assert_eq!(
            message(&ZH_CN, Lang::ZhCn, &above),
            (
                "委托被拒绝：[5016] 超过库存上限（600519）：上限 3,000 股，目前 2,300 股，在途买入 300 股，本单 800 股"
                    .to_string(),
                "5016 risk_above_upper".to_string()
            )
        );
        assert_eq!(
            message(&EN, Lang::En, &above).0,
            "Order rejected: [5016] Above the upper inventory level (600519): upper 3,000 shares, now 2,300 shares, working buys 300 shares, this order 800 shares"
        );
        let limit = refused(
            NoticeKind::Reject {
                code: 5015,
                ref_msg_type: MsgType::NewOrder.as_u8(),
            },
            "risk: day_limit ccy=CNY market=cna used=507850.00 limit=600000.00 order=850000.00",
        );
        assert_eq!(
            message(&ZH_CN, Lang::ZhCn, &limit).0,
            "请求被拒绝 / 新委托：[5015] 超过当日交易额度（CNY）：额度 600,000.00，已用 507,850.00，本单 850,000.00"
        );
        // Refused when the off-hours queue sent it.
        let release = refused(
            NoticeKind::Queue {
                status: QueueStatus::ReleaseRejected { reason: "risk".into() },
                code: 5018,
            },
            "release: risk: not_sellable market=cna symbol=600519 sellable=800 order=1200",
        );
        assert_eq!(
            message(&ZH_CN, Lang::ZhCn, &release).0,
            "开盘送出失败：[5018] 可卖数量不足（600519）：可卖 800 股，本单 1,200 股"
        );
        // The day's baseline not in place yet.
        let pending = refused(
            NoticeKind::OrderRejected { code: 6000 },
            "risk engine not ready: baseline pending",
        );
        assert_eq!(
            message(&ZH_CN, Lang::ZhCn, &pending).0,
            "委托被拒绝：[6000] 风控服务暂不可用（待换日同步）"
        );
        // A text without figures still names the condition; other rejections keep their description.
        let bare = refused(NoticeKind::OrderRejected { code: 5017 }, "");
        assert_eq!(message(&ZH_CN, Lang::ZhCn, &bare).0, "委托被拒绝：[5017] 低于库存下限");
        let other = refused(NoticeKind::OrderRejected { code: 5010 }, "risk: day_limit ccy=CNY");
        assert_eq!(
            message(&ZH_CN, Lang::ZhCn, &other).0,
            format!("委托被拒绝：[5010] {}", describe_reject_code(5010, Lang::ZhCn))
        );
        // A report of the order service is not read as one.
        let fix = refused(NoticeKind::ExecRejected { code: Some(5016) }, "K5016 risk_above_upper");
        assert_eq!(
            message(&ZH_CN, Lang::ZhCn, &fix).0,
            format!("委托被订单服务拒绝：[5016] {}", describe_reject_code(5016, Lang::ZhCn))
        );
        assert_eq!(
            rejection_text(Lang::ZhCn, 5016, "K5016 risk_above_upper"),
            describe_reject_code(5016, Lang::ZhCn)
        );
    }

    #[test]
    fn task_notices_name_the_instrument() {
        use kunlun_client::TaskStatus;
        let task = |kind, name: Option<&str>| TaskNotice {
            kind,
            task_id: 12,
            rev: 1,
            market: Market::CnA,
            symbol: "600519".into(),
            symbol_name: name.map(str::to_string),
        };
        assert_eq!(
            task_text(&ZH_CN, &task(TaskNoticeKind::Assigned, Some("贵州茅台"))),
            "新任务：贵州茅台 (600519)"
        );
        assert_eq!(
            task_text(
                &ZH_CN,
                &task(TaskNoticeKind::Ended(TaskStatus::Achieved), Some("贵州茅台"))
            ),
            "任务达成：贵州茅台 (600519)"
        );
        assert_eq!(
            task_text(&ZH_CN, &task(TaskNoticeKind::Ended(TaskStatus::Missed), None)),
            "任务未达成：600519"
        );
        assert_eq!(
            task_text(&EN, &task(TaskNoticeKind::Assigned, Some("贵州茅台"))),
            "New task: 贵州茅台 (600519)"
        );
    }

    #[test]
    fn an_announcement_shows_its_whole_text_in_the_interface_language() {
        use crate::model::announcements::tests::{custom, ended, upgrade, START_MS, UPGRADE_EN, UPGRADE_ZH};
        let a = upgrade(17, START_MS);
        let n = Notice {
            detail: a.wire.to_text().unwrap(),
            ..notice(NoticeKind::Announcement(Box::new(a.clone())))
        };
        assert_eq!(
            message(&ZH_CN, Lang::ZhCn, &n),
            (format!("【公告】{UPGRADE_ZH}"), "A1001 maintenance_upgrade".to_string())
        );
        assert_eq!(message(&EN, Lang::En, &n).0, format!("[Announcement] {UPGRADE_EN}"));
        assert_eq!(tone(&n), theme::WARN, "warning");
        // The end says so, in grey.
        let end = notice(NoticeKind::Announcement(Box::new(ended(&a))));
        assert_eq!(
            message(&ZH_CN, Lang::ZhCn, &end).0,
            format!("【公告】已结束：{UPGRADE_ZH}")
        );
        assert_eq!(
            message(&EN, Lang::En, &end).0,
            format!("[Announcement] Ended: {UPGRADE_EN}")
        );
        assert_eq!(tone(&end), theme::HINT);
        // A text in one language is shown in the other; info takes the colour of a new task.
        let info = notice(NoticeKind::Announcement(Box::new(custom(
            20,
            AnnouncementSeverity::Info,
            START_MS,
            10,
            None,
            Some("Closing early today.\nSee the notice."),
        ))));
        assert_eq!(
            message(&ZH_CN, Lang::ZhCn, &info),
            (
                "【公告】Closing early today.\nSee the notice.".to_string(),
                "A9000 custom".to_string()
            )
        );
        assert_eq!(tone(&info), theme::PENDING);
        // The hover: the code, category and severity, and the expected end of a lasting one.
        let now = (START_MS as u64 + 60_000) * 1_000;
        assert_eq!(
            announcement_hover(&ZH_CN, Lang::ZhCn, "Asia/Shanghai", &a, now),
            "A1001 维护 / 注意\n预计 16:25 结束"
        );
        assert_eq!(
            announcement_hover(&EN, Lang::En, "Asia/Shanghai", &ended(&a), now),
            "A1001 Maintenance / Warning"
        );
        let flash = custom(
            30,
            AnnouncementSeverity::Critical,
            START_MS,
            0,
            Some("五分钟后收盘。"),
            None,
        );
        assert_eq!(
            announcement_hover(&ZH_CN, Lang::ZhCn, "Asia/Shanghai", &flash, now),
            "A9000 一般 / 重要"
        );
        // Copy all: the code with its slug and the JSON as it arrived.
        let mut notices = Notices::default();
        notices.push(n.clone());
        let (zh, rows) = notices_csv(&ZH_CN, Lang::ZhCn, "Asia/Shanghai", &notices);
        assert_eq!(rows, 1);
        let line = zh.split("\r\n").nth(1).unwrap();
        assert!(line.starts_with(&format!("2026-11-04 08:46:07.204,【公告】{UPGRADE_ZH},,,A1001 maintenance_upgrade,\"{{\"\"v\"\":1,\"\"id\"\":17,")), "{line}");
    }

    #[test]
    fn a_refused_target_change_names_the_target() {
        let refused = notice(NoticeKind::Reject {
            code: 4004,
            ref_msg_type: MsgType::TargetSet.as_u8(),
        });
        assert_eq!(
            message(&ZH_CN, Lang::ZhCn, &refused).0,
            format!("请求被拒绝 / 目标：[4004] {}", describe_reject_code(4004, Lang::ZhCn))
        );
        assert_eq!(
            message(&EN, Lang::En, &refused).0,
            format!(
                "Request rejected / Target: [4004] {}",
                describe_reject_code(4004, Lang::En)
            )
        );
    }

    #[test]
    fn copy_all_writes_the_table_with_the_code_and_the_server_text() {
        let mut notices = Notices::default();
        notices.push(notice(NoticeKind::Server { kind: 1, market: None }));
        notices.push(Notice {
            client_order_id: Some("N12GMilDeKM7".into()),
            order_id: Some(78),
            order: Some(order()),
            detail: "K5009 market_halted market is closed".into(),
            ..notice(NoticeKind::ExecRejected { code: Some(5009) })
        });
        let tz = "Asia/Shanghai";
        let (zh, rows) = notices_csv(&ZH_CN, Lang::ZhCn, tz, &notices);
        assert_eq!(rows, 2);
        let lines: Vec<&str> = zh.split("\r\n").collect();
        assert_eq!(
            lines.len(),
            4,
            "a header, two rows, and the end of the last line: {zh:?}"
        );
        assert_eq!(lines[0], "时间,消息,委托编号,委托信息,代码,服务器原文");
        assert_eq!(
            lines[1],
            "2026-11-04 08:46:07.204,委托被订单服务拒绝：[5009] 该市场已暂停接受委托,N12GMilDeKM7,买入 600519 3 @ 1457.00 CNY,5009 market_halted,K5009 market_halted market is closed"
        );
        assert_eq!(
            lines[2],
            format!(
                "2026-11-04 08:46:07.204,{},,,,",
                describe_notification_kind(1, Lang::ZhCn)
            ),
            "the oldest last, empty cells empty"
        );
        assert_eq!(lines[3], "");

        // English, with a server text that needs quoting.
        let mut notices = Notices::default();
        notices.push(Notice {
            client_order_id: Some("N12GMilDeKM7".into()),
            order: Some(order()),
            detail: "K5009 market_halted: closed, \"halted\"".into(),
            ..notice(NoticeKind::ExecRejected { code: Some(5009) })
        });
        let (en, _) = notices_csv(&EN, Lang::En, tz, &notices);
        assert_eq!(
            en,
            "Time,Message,Order ID,Order,Code,Server text\r\n2026-11-04 08:46:07.204,Order rejected by the order service: [5009] The market has stopped accepting orders,N12GMilDeKM7,Buy 600519 3 @ 1457.00 CNY,5009 market_halted,\"K5009 market_halted: closed, \"\"halted\"\"\"\r\n"
        );
        assert_eq!(
            notices_csv(&EN, Lang::En, tz, &Notices::default()),
            ("Time,Message,Order ID,Order,Code,Server text\r\n".to_string(), 0)
        );
    }
}
