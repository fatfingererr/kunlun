//! Text output of client events: one line per event, plus indented item lines for query
//! answers.
//!
//! - Execution reports are printed from the SDK's decoded view. The fund comes from the
//!   frame header and is annotated when Tag 57 differs.
//! - The client runs the SDK in flag mode: a report whose trading day and `(49, 56, 34)` were
//!   seen before arrives with `duplicate` set, is printed as `[DUPLICATE] ... skipped`, and
//!   counts as `dup` instead of `exec`. Resends (`43=Y`) are marked `[43=Y]`, and reports
//!   recovered after a reconnect are marked `[BACKFILL]`.
//! - Query answers arrive with all parts assembled and print as a single answer. Positions,
//!   account PnL, and order PnL print one indented line per row with their exact amounts, a
//!   position a second one with its drawdown; `realized` and `unrealized` already include fee and
//!   tax.
//! - A position row shows its established cost `avg_cost=` (the FIFO cost of the open lots, fee
//!   and tax included, per share), then the round of the position: `lc=` the liquidation cost of
//!   the running round (its closes net of their fee and tax, per share), `since=` the trading day
//!   the round started (`0` for a position held before tracking started, `-` while flat), and
//!   `ended_lc=` the liquidation cost of a round that ended on the trading day. A cost that does
//!   not exist (a flat position, a round that closed nothing, no round ended), or that a server
//!   without rounds does not send, prints as `0`.
//! - The drawdown line under a position row reads the round's drawdown window at the row's own
//!   P&L to date (`cum_realized + unrealized` at the row's mark), with the functions of
//!   `kunlun_common::position::drawdown`: `mdd=` the max drawdown of the round, `mdd_pct=` it over
//!   the account's deposits in the row's currency, `rf=` the recovery factor (the round's P&L over
//!   the max drawdown; `0.00` when the max drawdown shows as `0.00%`), `dd_since=` the day the
//!   window started, `peak=` its highest P&L to date, `base=` the P&L to date at its start, and
//!   `ended_mdd=` the max drawdown of a round that ended on the trading day. A flat position shows
//!   `mdd=0 mdd_pct=0.00% rf=0.00`. A figure the row does not have prints as `-`: every figure of a
//!   held position not measured yet (its window starts at its next close) and of an answer without
//!   drawdowns (a server that predates them), `mdd_pct=` without deposits above zero in the row's
//!   currency. An account PnL row ends with the account's `mdd=`, `mdd_pct=`, `rf=` (the P&L since
//!   the start day over the max drawdown) and `dd_since=`, read the same way at the row's P&L to
//!   date; `-` before the account's first close and from a server without drawdowns. The deposits
//!   are the `transfers` of a cash answer ([`Deposits`]).
//! - Targets (the answer to `targets` and to a target change) print one line per symbol: the
//!   target day, `target=buy|sell|-` with its amount, `rev`, who changed it last, the day's buys
//!   and sells (`legs_day=0` while the target day has not begun), and `done=` the progress: the
//!   day's traded amount signed by the target's side (bought − sold for a buy target) over the
//!   target amount, in percent rounded half away from zero (`-` without a target). Cash prints
//!   one line per currency.
//! - The risk plan (the answer to `plan`) prints its risk day, whether its baseline is in place
//!   (`ready=1`), the settings version and the number of markets, pools and symbols, then one line
//!   per market the server lists (its mode and whether its orders are accepted, `ready=1`), one
//!   line per currency pool (baseline, adjustments, the limit as given and as an amount, used,
//!   remaining, the tracked markets that use it) and one line per symbol (mode, baseline position,
//!   the levels as quantities and as given, position now, working buys `wb` and sells `ws`, what
//!   may still be bought and sold, the market's sellable quantity). Percentages are as given: `50%` of the baseline cash, `-50%`
//!   or `+50%` of the baseline position.
//! - The tasks (the answer to `tasks`) print the `trading` view they come from (`generation`,
//!   `published_us`), the newest evaluation day and the number of tasks, then one line per task
//!   (revision, market and symbol, the assignment's status and the revision it belongs to, the
//!   goals as `qty>=20000,value>=30000000,avg_cost<=1650.00`, deadline, last trading day, the
//!   day judging starts after, what the revision changed, the goals and deadline before a
//!   substantive change as `prev=r2:qty>=15000@2026-11-13`, the creator, the note) and, for a task
//!   judged at least once, an indented `eval` line with the newest judgement: its day and
//!   revision, status, the figures judged and each goal as `kind:difference:met|unmet`.
//! - `ref=` is the `client_ref` of the request a `STATUS` or `REJECT` answers (0: none of this
//!   session); `clordid=` is the server-assigned ClOrdID (FIX tag 11, `-` when none was
//!   assigned) and `orig=` the original order's ClOrdID (tag 41).
//! - A `STATUS` of an order the account service holds in its off-hours queue is marked after
//!   `<< STATUS`: `[QUEUED until 2026-11-05 09:29:00 +08:00 (day 20261105)]` (in the market's
//!   local time; `replaced` follows the day after an amendment in the queue),
//!   `[CANCELED IN QUEUE]`, `[EXPIRED IN QUEUE not_released_in_window]`, or `[RELEASE REJECTED]`.
//!   Every status after the queued one carries `ref=0`: it goes to every session of the account.
//! - Market data prints as `<< MD` (the latest bar of a symbol), `<< MD RESULT` (the answer to a
//!   subscribe or unsubscribe, or the reject code that ended it), and `<< MD NOTICE`.
//! - A page of bars prints as `<< BARS` with one indented line per bar, its time in Shanghai time
//!   (or UTC) and its prices; a result other than `ok` names why there are no bars.
//! - The instrument master (the answer to `instruments`) prints one `<< INSTRUMENT` line per row
//!   asked for (code, name, board, status, flags, base price, limits, how the limits were set,
//!   order sizes, listing date) and an `== instruments` line with its day, revision, phase, row
//!   counts, how the reading ended and whether today's master is ready. Codes stay codes (no
//!   `名称 (代码)` text), for scripts.
//! - A system announcement (notification kind 8) prints as `== announcement #17 A1001
//!   [maintenance/warning] <text> (until 16:30)`: its number (`#17@2026-11-18` for one day of a daily
//!   one), code, category and severity, the English text (the Chinese one when there is no English
//!   one; line breaks as ` / `) and the end of its window in Shanghai time (`11-19 16:30` on another
//!   day; none for an instant one). Its end prints as `== announcement #17 ended`. Both count as
//!   notifications; a kind 8 whose text does not read prints as a plain `<< NOTIFY`.
//! - Connection lifecycle events print as `!!` or `==` notes and advance no counter.

use kunlun_client::common::wire::client::{MsgType, OrderStatus};
use kunlun_client::{
    announcement, bp_pct_text, centi_text, format_market_time, utc_to_market_local, Amount, Announcement, BarsPage,
    BarsResult, Board, CashSnapshot, Ccy, DecodedReport, DisconnectReason, DrawdownShown, DrawdownTrack,
    DrawdownWindow, Event, ExecEvent, ExecSource, InstrumentItem, InstrumentSet, InstrumentStatus, InstrumentsEnd,
    LevelBound, LimitInput, LimitSource, LoginResponse, MarketData, MarketNotice, MarketNoticeKind, MarketRejectReason,
    MarketState, PnlAmounts, PositionSnapshot, Price, QueryKind, QueryResult, QueueStatus, RejectCode, RiskPlan, Side,
    SubscribeResponse, TargetSnapshot, TaskEntry, TaskEval, TaskField, TaskGoals, Tasks, TodayStatus,
};

use crate::commands::EventKind;

fn px(p: &Option<Price>) -> String {
    p.map(|p| p.to_string()).unwrap_or_else(|| "-".into())
}

/// A cost of a position (established or liquidation cost), `0` without one.
fn cost_px(p: &Option<Price>) -> String {
    p.map_or_else(|| "0".into(), |p| p.to_string())
}

/// `buy` or `sell`.
pub fn side_text(side: Side) -> &'static str {
    match side {
        Side::Buy => "buy",
        Side::Sell => "sell",
    }
}

/// A status or reject code with its slug, for example `5013(target_conflict)`.
pub fn code_text(code: u16) -> String {
    match RejectCode::from_u16(code) {
        Some(c) => format!("{code}({})", c.slug()),
        None => code.to_string(),
    }
}

/// Mark of a status of the off-hours queue, followed by a space; empty for any other status.
fn queue_mark(s: &OrderStatus) -> String {
    match QueueStatus::parse(s) {
        Some(QueueStatus::Queued(q)) => format!(
            "[QUEUED until {} (day {}){}] ",
            q.full_time(),
            q.day,
            if q.replaced { " replaced" } else { "" }
        ),
        Some(QueueStatus::CanceledInQueue) => "[CANCELED IN QUEUE] ".to_string(),
        Some(QueueStatus::ExpiredInQueue { reason }) if reason.is_empty() => "[EXPIRED IN QUEUE] ".to_string(),
        Some(QueueStatus::ExpiredInQueue { reason }) => format!("[EXPIRED IN QUEUE {reason}] "),
        Some(QueueStatus::ReleaseRejected { .. }) => "[RELEASE REJECTED] ".to_string(),
        None => String::new(),
    }
}

/// One rendered event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// `expect` counter the event advances; `None` for connection lifecycle notes
    pub kind: Option<EventKind>,
    /// Text to print
    pub text: String,
}

impl Line {
    fn counted(kind: EventKind, text: String) -> Self {
        Self { kind: Some(kind), text }
    }

    fn note(text: String) -> Self {
        Self { kind: None, text }
    }
}

/// `<< LOGIN` line of an accepted or rejected login response.
pub fn login_line(r: &LoginResponse) -> String {
    if r.accepted {
        format!(
            "<< LOGIN ok account={} session_id={} text={:?}",
            r.full_account, r.session_id, r.text
        )
    } else {
        format!(
            "<< LOGIN rejected account={} code={} text={:?}",
            r.full_account,
            code_text(r.reject_code),
            r.text
        )
    }
}

/// The account's deposits per currency: the `transfers` (net cash allocations) of a cash answer,
/// the denominators of the max drawdown percentages of positions and account PnL.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Deposits(Vec<(Ccy, Amount)>);

impl Deposits {
    /// The deposits of the rows of a cash answer.
    pub fn of(cash: &[CashSnapshot]) -> Self {
        Deposits(cash.iter().map(|c| (c.ccy, c.transfers)).collect())
    }

    /// The deposits in `ccy`; `None` without a cash row in it.
    pub fn get(&self, ccy: Ccy) -> Option<Amount> {
        self.0.iter().find(|(c, _)| *c == ccy).map(|(_, a)| *a)
    }
}

/// Renders one event; `None` for events that print nothing. `login` is the response behind a
/// [`Event::LoggedIn`] and supplies the server text of the `<< LOGIN` line.
pub fn render(ev: &Event, login: Option<&LoginResponse>) -> Option<Line> {
    render_with(ev, login, None)
}

/// [`render`] with the account's deposits, the denominators of the max drawdown percentages of a
/// positions or PnL answer (`mdd_pct=-` without them).
pub fn render_with(ev: &Event, login: Option<&LoginResponse>, deposits: Option<&Deposits>) -> Option<Line> {
    let line = match ev {
        Event::LoggedIn { session_id, .. } => {
            let text = match login {
                Some(r) if r.session_id == *session_id => login_line(r),
                _ => format!("<< LOGIN ok session_id={session_id}"),
            };
            Line::counted(EventKind::Login, text)
        }
        Event::Exec(e) => exec(e),
        Event::OrderStatus(s) => Line::counted(
            EventKind::Status,
            format!(
                "<< STATUS {}account={} ref={} order_id={} clordid={} 39={} code={} ts_us={} text={:?}",
                queue_mark(s),
                s.full_account,
                s.client_ref,
                s.order_id,
                if s.client_order_id.is_empty() {
                    "-"
                } else {
                    &s.client_order_id
                },
                s.ord_status.as_fix(),
                code_text(s.reject_code),
                s.ts_us,
                s.text
            ),
        ),
        Event::QueryResult { request_id, result } => match result {
            Ok(r) => Line::counted(EventKind::Query, query(r, deposits)),
            Err(e) => Line::note(format!("!! query request_id={request_id} failed: {e}")),
        },
        Event::Reject(r) => Line::counted(
            EventKind::Reject,
            format!(
                "<< REJECT code={} ref_type=0x{:02X} ref={} text={:?}",
                code_text(r.code),
                r.ref_msg_type,
                r.client_ref,
                r.text
            ),
        ),
        Event::Notification(n) => match announcement(n) {
            Some(a) => Line::counted(EventKind::Notify, announcement_line(&a)),
            None => Line::counted(
                EventKind::Notify,
                format!(
                    "<< NOTIFY kind={} market={} ts_ms={} text={:?}",
                    n.kind,
                    n.market.map(|m| m.as_str()).unwrap_or("-"),
                    n.ts_ms,
                    n.text
                ),
            ),
        },
        Event::SubscribeResult(r) => Line::counted(EventKind::MdResult, md_result(r)),
        Event::MarketData(d) => Line::counted(EventKind::Md, md_data(d)),
        Event::MarketNotice(n) => Line::counted(EventKind::MdNotice, md_notice(n)),
        Event::BarsResult { request_id, result } => match result {
            Ok(p) => Line::counted(EventKind::Bars, bars_page(p, None, false)),
            Err(e) => Line::note(format!("!! bars request_id={request_id} failed: {e}")),
        },
        Event::UndecodableFrame { msg_type, error } if *msg_type == MsgType::ExecReport.as_u8() => {
            Line::counted(EventKind::Exec, format!("<< EXEC undecodable({error})"))
        }
        Event::UndecodableFrame { error, .. } => Line::note(format!("!! failed to decode downstream message: {error}")),
        Event::Disconnected { reason } => {
            return disconnected(reason).map(Line::note);
        }
        Event::Reconnecting {
            attempt,
            delay,
            last_error,
        } => {
            let last = last_error
                .as_ref()
                .map(|e| format!(" last_error={:?}", e.to_string()))
                .unwrap_or_default();
            Line::note(format!(
                "== reconnecting attempt={attempt} delay_ms={}{last}",
                delay.as_millis()
            ))
        }
        Event::BackfillDone {
            since_reply_seq,
            replayed,
        } => Line::note(format!(
            "== backfill done since_reply_seq={since_reply_seq} replayed={replayed}"
        )),
        Event::Closed { error: Some(e) } => Line::note(format!("!! reconnect stopped: {e}")),
        Event::Closed { error: None } => {
            return None;
        }
    };
    Some(line)
}

/// `== announcement #17 A1001 [maintenance/warning] <text> (until 16:30)`, or `== announcement #17 ended`.
pub fn announcement_line(a: &Announcement) -> String {
    let key = match &a.occ {
        Some(d) => format!("#{}@{d}", a.id),
        None => format!("#{}", a.id),
    };
    if a.is_ended() {
        return format!("== announcement {key} ended");
    }
    let text = a.text(kunlun_client::Lang::En).replace('\n', " / ");
    let until = a.end_ms.and_then(|end| {
        let end = utc_to_market_local(kunlun_client::Market::CnA, end.saturating_mul(1_000))?;
        let start = a
            .start_ms
            .and_then(|s| utc_to_market_local(kunlun_client::Market::CnA, s.saturating_mul(1_000)));
        Some(if start.is_some_and(|s| s.date() == end.date()) {
            end.format("%H:%M").to_string()
        } else {
            end.format("%m-%d %H:%M").to_string()
        })
    });
    let until = until.map(|u| format!(" (until {u})")).unwrap_or_default();
    format!(
        "== announcement {key} {} [{}/{}] {text}{until}",
        a.code_text(),
        a.cat.as_str(),
        a.sev.as_str()
    )
}

fn market_state(code: u8) -> String {
    match MarketState::from_u8(code) {
        Some(MarketState::Open) => "open".into(),
        Some(MarketState::Break) => "break".into(),
        Some(MarketState::Closed) => "closed".into(),
        Some(MarketState::NonTrading) => "non_trading".into(),
        Some(MarketState::SourceDegraded) => "source_degraded".into(),
        None => code.to_string(),
    }
}

fn notice_kind(code: u8) -> String {
    match MarketNoticeKind::from_u8(code) {
        Some(MarketNoticeKind::MarketState) => "market_state".into(),
        Some(MarketNoticeKind::SourceDegraded) => "source_degraded".into(),
        Some(MarketNoticeKind::SourceRecovered) => "source_recovered".into(),
        Some(MarketNoticeKind::SymbolUnknown) => "symbol_unknown".into(),
        Some(MarketNoticeKind::ServiceShutdown) => "service_shutdown".into(),
        Some(MarketNoticeKind::InstrumentsUpdated) => "instruments_updated".into(),
        None => code.to_string(),
    }
}

fn reject_reason(code: u8) -> String {
    match MarketRejectReason::from_u8(code) {
        Some(MarketRejectReason::UnknownSymbol) => "unknown_symbol".into(),
        Some(MarketRejectReason::ConnectionLimit) => "connection_limit".into(),
        Some(MarketRejectReason::MarketNotSupported) => "market_not_supported".into(),
        Some(MarketRejectReason::NotSubscribed) => "not_subscribed".into(),
        None => code.to_string(),
    }
}

/// The name of a code by `name_of`, the number when the code is unknown.
fn code_name(code: u8, name_of: impl Fn(u8) -> Option<&'static str>) -> String {
    name_of(code).map_or_else(|| code.to_string(), str::to_string)
}

/// `<< INSTRUMENT` line of one row of the master, prices at `px_scale`.
pub fn instrument_line(r: &InstrumentItem, px_scale: u8) -> String {
    let price = |m: Option<i64>| {
        m.and_then(|v| Price::new(v, px_scale))
            .map_or_else(|| "-".to_string(), |p| p.to_string())
    };
    let list_date = if r.list_date == 0 {
        "-".to_string()
    } else {
        r.list_date.to_string()
    };
    let pct = if r.limit_pct == 0 {
        "-".to_string()
    } else {
        r.limit_pct.to_string()
    };
    format!(
        "<< INSTRUMENT {} {:?} board={} status={} flags={} prev_close={} limit_up={} limit_down={} pct={pct} limits={} qty={}/{} listed={list_date} industry={}",
        r.symbol,
        r.name,
        code_name(r.board, |c| Board::from_u8(c).map(Board::as_str)),
        code_name(r.status, |c| InstrumentStatus::from_u8(c).map(InstrumentStatus::as_str)),
        r.flags,
        price(r.prev_close_m),
        price(r.limit_up_m),
        price(r.limit_down_m),
        code_name(r.limit_source, |c| LimitSource::from_u8(c).map(LimitSource::as_str)),
        r.min_qty,
        r.qty_step,
        r.industry.as_deref().unwrap_or("-")
    )
}

/// `== instruments` line of a reading of the master, `matched` rows printed, against `today`
/// (`YYYYMMDD`, Shanghai).
pub fn instruments_summary(set: &InstrumentSet, matched: usize, today: u32) -> String {
    let end = match set.end {
        InstrumentsEnd::Complete => "complete",
        InstrumentsEnd::Failed => "failed",
        InstrumentsEnd::Cancelled => "cancelled",
        InstrumentsEnd::PageLimit => "page_limit",
    };
    let result = set
        .instruments_result()
        .map_or_else(|| set.result.to_string(), |r| r.as_str().to_string());
    let reject = if set.reject_code != 0 {
        format!(" reject={}", code_text(set.reject_code))
    } else {
        String::new()
    };
    let today_status = match set.today_status(today) {
        TodayStatus::Ready => "ready",
        TodayStatus::NotStarted => "not_started",
        TodayStatus::Pending => "pending",
        TodayStatus::Failed => "failed",
        TodayStatus::NonTrading => "non_trading",
        TodayStatus::Unknown => "unknown",
    };
    format!(
        "== instruments day={} rev={} phase={} total={} rows={} pages={} restarts={} end={end} result={result}{reject} latest_day={} latest_status={} today={today} today_status={today_status} prices_current={} matched={matched}",
        set.trading_day,
        set.rev,
        set.phase.map_or("-", |p| p.as_str()),
        set.total,
        set.len(),
        set.pages,
        set.restarts,
        set.latest_day,
        set.latest_status.map_or("-", |s| s.as_str()),
        u8::from(set.prices_current(today))
    )
}

/// Name of a bar page's result code.
pub fn bars_result(code: u8) -> String {
    BarsResult::from_u8(code).map_or_else(|| code.to_string(), |r| r.as_str().to_string())
}

/// A time of a bar range: Shanghai time, or UTC with `utc`; `-` for 0.
pub fn bar_time(us: i64, utc: bool) -> String {
    if us == 0 {
        return "-".into();
    }
    if utc {
        return chrono::DateTime::from_timestamp_micros(us)
            .map_or_else(|| "-".to_string(), |t| t.format("%Y-%m-%d %H:%M").to_string());
    }
    format_market_time(kunlun_client::Market::CnA, us)
}

/// `<< BARS` line of a page (`page` its number when read with others) and one indented line per bar.
pub fn bars_page(p: &BarsPage, page: Option<usize>, utc: bool) -> String {
    let reject = if p.reject_code != 0 {
        format!(" reject={}", code_text(p.reject_code))
    } else {
        String::new()
    };
    let mut out = format!(
        "<< BARS {}request_id={} result={}{reject} bars={} next_cursor={} has_more={}",
        page.map(|n| format!("page={n} ")).unwrap_or_default(),
        p.request_id,
        bars_result(p.result),
        p.bars.len(),
        bar_time(p.next_cursor_us, utc),
        u8::from(p.has_more)
    );
    for b in &p.bars {
        out.push_str(&format!(
            "\n     {} O={} H={} L={} C={} vol={} final={}",
            bar_time(b.bar_end_us, utc),
            b.open,
            b.high,
            b.low,
            b.close,
            b.volume,
            u8::from(b.is_final)
        ));
    }
    out
}

fn md_result(r: &SubscribeResponse) -> String {
    let active: Vec<&str> = r.active.iter().map(|i| i.symbol.as_str()).collect();
    let rejected: Vec<String> = r
        .rejected
        .iter()
        .map(|x| format!("{}({})", x.item.symbol, reject_reason(x.reason)))
        .collect();
    format!(
        "<< MD RESULT request_id={} status={} active={} rejected={}",
        r.request_id,
        code_text(r.status),
        if active.is_empty() {
            "-".to_string()
        } else {
            active.join(",")
        },
        if rejected.is_empty() {
            "-".to_string()
        } else {
            rejected.join(",")
        }
    )
}

fn md_data(d: &MarketData) -> String {
    format!(
        "<< MD {} {} day={} end_us={} O={} H={} L={} C={} vol={} final={} prev_close={} fresh_until_us={} state={}",
        d.market.as_str(),
        d.symbol,
        d.trading_day,
        d.bar_end_us,
        d.open,
        d.high,
        d.low,
        d.close,
        d.volume,
        u8::from(d.is_final),
        px(&d.prev_close),
        d.fresh_until_us,
        market_state(d.state)
    )
}

fn md_notice(n: &MarketNotice) -> String {
    format!(
        "<< MD NOTICE kind={} market={} state={} symbol={} until_us={} text={:?}",
        notice_kind(n.kind),
        n.market.map(|m| m.as_str()).unwrap_or("-"),
        market_state(n.state),
        if n.symbol.is_empty() { "-" } else { &n.symbol },
        n.until_us,
        n.text
    )
}

fn disconnected(reason: &DisconnectReason) -> Option<String> {
    Some(match reason {
        DisconnectReason::ServerClosed | DisconnectReason::ServiceShutdown => "!! connection closed".to_string(),
        DisconnectReason::HeartbeatTimeout => "!! connection closed: heartbeat timeout".to_string(),
        DisconnectReason::Io(e) => format!("!! connection closed: {e}"),
        DisconnectReason::Protocol(e) => format!("!! failed to decode downstream message: {e}\n!! connection closed"),
        DisconnectReason::ClientClosed => {
            return None;
        }
    })
}

fn exec(e: &ExecEvent) -> Line {
    let fund = e.full_account.fund_str();
    let header = format!(
        "reply_seq={} fund={} account={}",
        e.reply_seq,
        fund,
        e.full_account.account_str()
    );
    let v = &e.meta;
    let poss_dup = if e.poss_resend { " [43=Y]" } else { "" };
    if e.duplicate {
        return Line::counted(
            EventKind::Dup,
            format!(
                "<< EXEC [DUPLICATE]{poss_dup} {header} 49={} 56={} 34={} skipped",
                v.sender_comp_id, v.target_comp_id, v.msg_seq_num
            ),
        );
    }
    let tag57 = v.full_account.fund_str();
    let fund_note = if tag57 != fund {
        format!(" [Tag57={tag57} does not match header]")
    } else {
        String::new()
    };
    let backfill = if e.source == ExecSource::Backfill {
        " [BACKFILL]"
    } else {
        ""
    };
    let body = match &e.report {
        DecodedReport::Exec(x) => format!(
            "150={} 39={} order_id={} clordid={}{} {} {} qty={} px={} last={}@{} cum={} leaves={} avg={}{}",
            x.exec_type.as_fix(),
            x.ord_status.as_fix(),
            x.order_id,
            x.client_order_id,
            x.orig_client_order_id
                .as_ref()
                .map(|o| format!(" orig={o}"))
                .unwrap_or_default(),
            x.symbol,
            x.side.as_fix(),
            x.order_qty,
            px(&x.price),
            x.last_qty,
            px(&x.last_px),
            x.cum_qty,
            x.leaves_qty,
            px(&x.avg_px),
            x.text.as_ref().map(|t| format!(" 58={t:?}")).unwrap_or_default()
        ),
        DecodedReport::CancelReject(c) => format!(
            "35=9 order_id={} clordid={} orig={} 39={} 434={:?} 102={} 58={:?}",
            c.order_id,
            c.client_order_id,
            c.orig_client_order_id,
            c.ord_status.as_fix(),
            c.response_to,
            c.reason,
            c.text
        ),
    };
    Line::counted(
        EventKind::Exec,
        format!(
            "<< EXEC{backfill}{poss_dup} {header}{fund_note} 34={} {body}",
            v.msg_seq_num
        ),
    )
}

fn figures(f: &PnlAmounts) -> String {
    format!(
        "day_pnl={} carry={} trading={} fee={} tax={} day_net={} realized={} unrealized={} value={} cum_realized={} cum_fee={} cum_tax={}",
        f.day_pnl,
        f.carry,
        f.trading,
        f.fee,
        f.tax,
        f.day_net,
        f.realized,
        f.unrealized,
        f.market_value,
        f.cum_realized,
        f.cum_fee,
        f.cum_tax
    )
}

/// `-` for a figure a row does not have.
fn or_dash<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map_or_else(|| "-".to_string(), |v| v.to_string())
}

/// A row's P&L to date: `cum_realized + unrealized`, at the row's mark.
fn to_date(f: &PnlAmounts) -> Amount {
    f.cum_realized + f.unrealized
}

/// `mdd=… mdd_pct=… rf=… dd_since=…`: the max drawdown of a read with the figures shown for it
/// ([`DrawdownShown`]) and the window's start day; `-` for each one missing.
fn drawdown_figures(read: Option<(Amount, DrawdownShown)>, since: Option<u32>) -> String {
    let (mdd, pct, rf) = match read {
        Some((mdd, shown)) => (
            mdd.to_string(),
            or_dash(shown.mdd_bp.map(bp_pct_text)),
            centi_text(shown.recovery_centi),
        ),
        None => ("-".to_string(), "-".to_string(), "-".to_string()),
    };
    format!("mdd={mdd} mdd_pct={pct} rf={rf} dd_since={}", or_dash(since))
}

/// The drawdown line of a position: the window of its round in `track`, read at the row's P&L to
/// date, the percentage taken over `capital`, then `peak=`, `base=` and `ended_mdd=`. A flat
/// position without a window shows a max drawdown of zero; a held one without a window (not
/// measured until its next close), and a row without `track`, show none.
fn position_drawdown(p: &PositionSnapshot, track: Option<&DrawdownTrack>, capital: Option<Amount>) -> String {
    let window = track.and_then(|t| t.window);
    let now = window.map(|w| w.at(to_date(&p.figures)));
    let read = match (track, now) {
        (_, Some(now)) => Some((now.mdd, now.shown(capital))),
        (Some(_), None) if p.qty == 0 => Some((Amount::ZERO, DrawdownShown::of(Amount::ZERO, Amount::ZERO, capital))),
        _ => None,
    };
    format!(
        "{} peak={} base={} ended_mdd={}",
        drawdown_figures(read, window.map(|w| w.since_day)),
        or_dash(now.map(|n| n.peak)),
        or_dash(window.map(|w| w.base)),
        or_dash(track.and_then(|t| t.ended).map(|e| e.mdd))
    )
}

/// The account's drawdown on a PnL row: `window` read at the row's P&L to date, the percentage
/// taken over `capital`.
fn account_drawdown(f: &PnlAmounts, window: Option<&DrawdownWindow>, capital: Option<Amount>) -> String {
    let read = window.map(|w| {
        let now = w.at(to_date(f));
        (now.mdd, now.shown(capital))
    });
    drawdown_figures(read, window.map(|w| w.since_day))
}

fn position_lines(r: &QueryResult, deposits: Option<&Deposits>) -> String {
    let mut s = format!(" positions={}", r.positions.len());
    for (i, p) in r.positions.iter().enumerate() {
        let round = r.rounds.get(i).copied().flatten();
        // The running round's first day; a flat position has none.
        let since = round
            .filter(|_| p.qty != 0)
            .map_or_else(|| "-".to_string(), |c| c.since_day.to_string());
        s.push_str(
            &format!(
                "\n     {} {} {} {} day={} qty={} q_open={} lots={} cost={} avg_cost={} lc={} since={} ended_lc={} avg_px={} mark={}({}){} prev_close={} fifo_rev={} {}",
                p.market.as_str(),
                p.symbol,
                p.trade_class,
                p.ccy,
                p.trading_day,
                p.qty,
                p.q_open,
                p.lots,
                p.cost,
                cost_px(&p.avg_cost),
                cost_px(&round.and_then(|c| c.lc)),
                since,
                cost_px(&round.and_then(|c| c.ended_lc)),
                px(&p.avg_px),
                px(&p.mark),
                p.mark_kind.as_str(),
                if p.mark_stale { "[stale]" } else { "" },
                px(&p.prev_close),
                p.fifo_rev,
                figures(&p.figures)
            )
        );
        let capital = deposits.and_then(|d| d.get(p.ccy));
        s.push_str(&format!("\n       {}", position_drawdown(p, r.drawdown(i), capital)));
    }
    s
}

fn pnl_lines(r: &QueryResult, deposits: Option<&Deposits>) -> String {
    let mut s = format!(" pnl={}", r.pnl.len());
    for (j, t) in r.pnl.iter().enumerate() {
        let capital = deposits.and_then(|d| d.get(t.ccy));
        s.push_str(&format!(
            "\n     {} {} day={} positions={} {} {}",
            t.market.as_str(),
            t.ccy,
            t.trading_day,
            t.positions,
            figures(&t.figures),
            account_drawdown(&t.figures, r.pnl_drawdown(j), capital)
        ));
    }
    s
}

fn order_pnl_lines(r: &QueryResult) -> String {
    let mut s = format!(" order_pnls={}", r.order_pnls.len());
    for o in &r.order_pnls {
        let row = if o.is_carry_row() {
            "carry".to_string()
        } else {
            format!(
                "order_id={} {} 39={} qty={} cum={}",
                o.order_id,
                o.side.map_or("-", |x| x.as_fix()),
                o.ord_status.map_or("-", |x| x.as_fix()),
                o.order_qty,
                o.cum_qty
            )
        };
        s.push_str(&format!(
            "\n     {row} {} {} {} {} day={} filled={} filled_amt={} open={} open_cost={} mark={}({}) {}",
            o.market.as_str(),
            o.symbol,
            o.trade_class,
            o.ccy,
            o.trading_day,
            o.fill_qty,
            o.fill_amt,
            o.open_qty,
            o.open_cost,
            px(&o.mark),
            o.mark_kind.as_str(),
            figures(&o.figures)
        ));
    }
    s
}

/// Progress of the row's target in basis points: the day's traded amount signed by the target's
/// side over the target amount, rounded half away from zero; `None` without a target.
pub fn progress_bp(t: &TargetSnapshot) -> Option<i128> {
    let side = t.side?;
    if !t.amount.is_positive() {
        return None;
    }
    let traded = match side {
        Side::Buy => t.day_buy_amt.checked_sub(t.day_sell_amt)?,
        Side::Sell => t.day_sell_amt.checked_sub(t.day_buy_amt)?,
    };
    let num = traded.0.checked_mul(10_000)?;
    let (q, r) = (num / t.amount.0, num % t.amount.0);
    Some(if 2 * r.abs() >= t.amount.0 { q + num.signum() } else { q })
}

/// Basis points as a percentage with two decimals, for example `45.42%`.
fn percent(bp: i128) -> String {
    format!(
        "{}{}.{:02}%",
        if bp < 0 { "-" } else { "" },
        bp.unsigned_abs() / 100,
        bp.unsigned_abs() % 100
    )
}

fn target_lines(r: &QueryResult) -> String {
    let mut s = format!(" targets={}", r.targets.len());
    for t in &r.targets {
        s.push_str(
            &format!(
                "\n     {} {} {} day={} target={} amount={} rev={} source={} set_us={} session_id={} prev={} prev_amount={} legs_day={} bought={}/{} sold={}/{} done={}",
                t.market.as_str(),
                t.symbol,
                t.ccy,
                t.trading_day,
                t.side.map_or("-", side_text),
                t.amount,
                t.rev,
                t.source.as_str(),
                t.set_us,
                t.set_session_id,
                t.prev_side.map_or("-", side_text),
                t.prev_amount,
                t.legs_day,
                t.day_buy_qty,
                t.day_buy_amt,
                t.day_sell_qty,
                t.day_sell_amt,
                progress_bp(t).map_or_else(|| "-".to_string(), percent)
            )
        );
        if !t.note.is_empty() {
            s.push_str(&format!(" note={:?}", t.note));
        }
    }
    s
}

/// Basis points as a percentage without trailing zeros (`5000` is `50%`, `1250` is `12.5%`,
/// `1` is `0.01%`); `signed` puts `+` before a value above zero.
pub fn bp_text(bp: i64, signed: bool) -> String {
    let sign = if bp < 0 {
        "-"
    } else if signed && bp > 0 {
        "+"
    } else {
        ""
    };
    let (whole, frac) = (bp.unsigned_abs() / 100, bp.unsigned_abs() % 100);
    match frac {
        0 => format!("{sign}{whole}%"),
        f if f % 10 == 0 => format!("{sign}{whole}.{}%", f / 10),
        f => format!("{sign}{whole}.{f:02}%"),
    }
}

/// A limit as given: `75%` or the amount.
fn limit_text(l: &LimitInput) -> String {
    match l {
        LimitInput::Pct { bp } => bp_text(i64::from(*bp), false),
        LimitInput::Amount { amount } => amount.to_string(),
    }
}

/// An inventory level as given: `-50%`, `+20%`, the quantity, or `none` for one given as 0.
fn level_text(l: &LevelBound) -> String {
    if l.is_unbounded() {
        return "none".to_string();
    }
    match l {
        LevelBound::Pct { bp } => bp_text(i64::from(*bp), true),
        LevelBound::Qty { qty } => qty.to_string(),
    }
}

fn plan_lines(p: &RiskPlan) -> String {
    let h = &p.header;
    let mut s = format!(
        " plan day={} ready={} synced_us={} version={} markets={} pools={} symbols={}",
        h.day.map_or_else(|| "-".to_string(), |d| d.to_string()),
        u8::from(h.ready),
        h.synced_us,
        h.version,
        p.markets.len(),
        p.pools.len(),
        p.symbols.len()
    );
    for m in &p.markets {
        s.push_str(&format!(
            "\n     {} mode={} ready={}",
            m.market.as_str(),
            m.mode.as_str(),
            u8::from(m.ready)
        ));
    }
    for pool in &p.pools {
        let markets: Vec<&str> = pool.markets.iter().map(|m| m.as_str()).collect();
        s.push_str(
            &format!(
                "\n     {} base={} adj_margin={} adj_funding={} limit_input={} limit={} used={} remaining={} source={} set_us={} clamped={} markets={}",
                pool.ccy,
                pool.base_cash,
                pool.adj_margin,
                pool.adj_funding,
                limit_text(&pool.limit_input),
                pool.limit,
                pool.used,
                pool.remaining,
                pool.source.as_str(),
                pool.set_us,
                u8::from(pool.clamped),
                if markets.is_empty() { "-".to_string() } else { markets.join(",") }
            )
        );
    }
    for sym in &p.symbols {
        s.push_str(
            &format!(
                "\n     {} {} mode={} base={} lower={} upper={} lower_input={} upper_input={} qty_now={} wb={} ws={} buyable={} can_sell={} sellable={} source={} set_us={}",
                sym.market.as_str(),
                sym.symbol,
                sym.mode.as_str(),
                sym.base_qty,
                if sym.lower_bounded() { sym.lower.to_string() } else { "none".to_string() },
                if sym.upper_bounded() { sym.upper.to_string() } else { "none".to_string() },
                level_text(&sym.lower_input),
                level_text(&sym.upper_input),
                sym.qty_now,
                sym.working_buy,
                sym.working_sell,
                if sym.upper_bounded() { sym.buyable().to_string() } else { "none".to_string() },
                if sym.lower == i64::MIN { "none".to_string() } else { sym.can_sell().to_string() },
                sym.sellable.map_or_else(|| "-".to_string(), |v| v.to_string()),
                sym.source.as_str(),
                sym.set_us
            )
        );
    }
    s
}

/// Goals as `qty>=20000,value>=30000000,avg_cost<=1650.00`; `-` without any.
pub fn goals_text(g: &TaskGoals) -> String {
    let cmp = |c: kunlun_client::GoalCmp| match c {
        kunlun_client::GoalCmp::Gte => ">=",
        kunlun_client::GoalCmp::Lte => "<=",
    };
    let mut parts = Vec::new();
    if let Some(q) = &g.qty {
        parts.push(format!("qty{}{}", cmp(q.cmp), q.value));
    }
    if let Some(v) = &g.value {
        parts.push(format!("value{}{}", cmp(v.cmp), v.value));
    }
    if let Some(c) = &g.avg_cost {
        parts.push(format!("avg_cost{}{}", cmp(c.cmp), c.value));
    }
    if parts.is_empty() {
        "-".into()
    } else {
        parts.join(",")
    }
}

/// The newest judgement of a task: day, revision, status, the figures and each goal as
/// `kind:difference:met|unmet` (`-` for a difference without a figure).
fn eval_line(e: &TaskEval) -> String {
    let check = |kind: &str, diff: Option<String>, met: bool| {
        format!(
            "{kind}:{}:{}",
            diff.unwrap_or_else(|| "-".into()),
            if met { "met" } else { "unmet" }
        )
    };
    let mut checks = Vec::new();
    if let Some(c) = &e.goals.qty {
        checks.push(check("qty", c.diff.map(|d| d.to_string()), c.met));
    }
    if let Some(c) = &e.goals.value {
        checks.push(check("value", c.diff.map(|d| d.to_string()), c.met));
    }
    if let Some(c) = &e.goals.avg_cost {
        checks.push(check("avg_cost", c.diff.map(|d| d.to_string()), c.met));
    }
    format!(
        "eval day={} rev={} status={} late={} cost_exact={} qty={} value={} avg_cost={} mark={}({}) checks={}",
        e.day,
        e.rev,
        e.status.as_str(),
        u8::from(e.late),
        u8::from(e.cost_exact),
        e.qty,
        e.value.map_or_else(|| "-".to_string(), |v| v.to_string()),
        px(&e.avg_cost),
        px(&e.mark),
        e.mark_kind.as_str(),
        if checks.is_empty() {
            "-".to_string()
        } else {
            checks.join(",")
        }
    )
}

fn task_line(t: &TaskEntry) -> String {
    let opt_day = |d: Option<kunlun_client::TaskDay>| d.map_or_else(|| "-".to_string(), |d| d.to_string());
    let changed: Vec<&str> = t.changed.iter().map(|f: &TaskField| f.as_str()).collect();
    let prev = t.prev.as_ref().map_or_else(
        || "-".to_string(),
        |p| format!("r{}:{}@{}", p.rev, goals_text(&p.goals), p.deadline),
    );
    format!(
        "task={} rev={} {} {} name={} status={} status_rev={} goals={} deadline={} last_trading_day={} judged_from={} changed={} substantive={} prev={} created_by={} assigned_us={} ended_us={} note={:?}",
        t.task_id,
        t.rev,
        t.market.as_str(),
        t.symbol,
        t.symbol_name.as_deref().unwrap_or("-"),
        t.status.as_str(),
        t.status_rev,
        goals_text(&t.goals),
        t.deadline,
        opt_day(t.last_trading_day),
        t.judged_from,
        if changed.is_empty() { "-".to_string() } else { changed.join(",") },
        u8::from(t.substantive),
        prev,
        t.created_by,
        t.assigned_us,
        t.ended_us.map_or_else(|| "-".to_string(), |v| v.to_string()),
        t.note.as_deref().unwrap_or("")
    )
}

fn task_lines(t: &Tasks) -> String {
    let h = &t.header;
    let mut s = format!(
        " tasks generation={} published_us={} last_eval_day={} count={}",
        h.generation,
        h.published_us,
        h.last_eval_day.map_or_else(|| "-".to_string(), |d| d.to_string()),
        t.entries.len()
    );
    for e in &t.entries {
        s.push_str(&format!("\n     {}", task_line(e)));
        if let Some(ev) = &e.last_eval {
            s.push_str(&format!("\n       {}", eval_line(ev)));
        }
    }
    s
}

fn cash_lines(r: &QueryResult) -> String {
    let mut s = format!(" cash={}", r.cash.len());
    for c in &r.cash {
        s.push_str(&format!(
            "\n     {} transfers={} flows={} cash={} orders={} margin={} recallable={}",
            c.ccy, c.transfers, c.flows, c.cash, c.orders, c.margin, c.recallable
        ));
    }
    s
}

fn query(r: &QueryResult, deposits: Option<&Deposits>) -> String {
    let mut out = format!(
        "<< QUERY request_id={} status={} last=true",
        r.request_id,
        code_text(r.status)
    );
    let orders = || {
        let mut s = format!(" orders={}", r.orders.len());
        for o in &r.orders {
            s.push_str(&format!(
                "\n     order_id={} clordid={} {} {} {}@{} cum={} leaves={} avg={} 39={}",
                o.order_id,
                o.client_order_id,
                o.symbol,
                o.side.as_fix(),
                o.qty,
                o.price,
                o.cum_qty,
                o.leaves_qty,
                px(&o.avg_px),
                o.ord_status.as_fix()
            ));
        }
        s
    };
    let failed_empty = r.status != 0
        && r.orders.is_empty()
        && r.replies.is_empty()
        && r.positions.is_empty()
        && r.pnl.is_empty()
        && r.order_pnls.is_empty()
        && r.targets.is_empty()
        && r.cash.is_empty()
        && r.risk_plan.is_none()
        && r.tasks.is_none();
    match r.kind {
        _ if failed_empty => out.push_str(" body=empty"),
        QueryKind::Order(_) if r.orders.is_empty() => out.push_str(" body=empty"),
        QueryKind::Orders | QueryKind::Order(_) => out.push_str(&orders()),
        QueryKind::RepliesSinceSeq(_) | QueryKind::RepliesSinceUs(_) => {
            out.push_str(&format!(" replies={}", r.replies.len()));
            for rec in &r.replies {
                let fix = String::from_utf8_lossy(&rec.fix).replace('\x01', "|");
                out.push_str(&format!("\n     reply_seq={} ts_us={} {fix}", rec.reply_seq, rec.ts_us));
            }
        }
        QueryKind::Positions
        | QueryKind::PositionsIntraday
        | QueryKind::PositionsCosts
        | QueryKind::PositionsDrawdown => out.push_str(&position_lines(r, deposits)),
        QueryKind::AccountPnl | QueryKind::AccountPnlDrawdown => out.push_str(&pnl_lines(r, deposits)),
        QueryKind::OrderPnls(_) => out.push_str(&order_pnl_lines(r)),
        QueryKind::Targets => out.push_str(&target_lines(r)),
        QueryKind::AccountCash => out.push_str(&cash_lines(r)),
        QueryKind::RiskPlan => match &r.risk_plan {
            Some(p) => out.push_str(&plan_lines(p)),
            None => out.push_str(" body=empty"),
        },
        QueryKind::Tasks => match &r.tasks {
            Some(t) => out.push_str(&task_lines(t)),
            None => out.push_str(" body=empty"),
        },
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    use kunlun_client::common::engine::{ExecReport, ExecType, OrdStatus};
    use kunlun_client::common::fix_protocol::dialect::{decode_report, encode_exec_report, Header};
    use kunlun_client::common::wire::client::OrderSnapshot;
    use kunlun_client::{ClientError, FullAccount, Market, OrdType, Side, TimeInForce};

    fn fa() -> FullAccount {
        "A0010000001".parse().unwrap()
    }

    fn report() -> ExecReport {
        ExecReport {
            exec_id: "F202601050000000001".into(),
            order_id: 42,
            full_account: fa(),
            client_order_id: "Nrcrr9idbTdz".into(),
            orig_client_order_id: None,
            market: Market::Fx,
            exchange: None,
            symbol: "EURUSD".into(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            exec_type: ExecType::Trade,
            ord_status: OrdStatus::Filled,
            order_qty: 1000,
            price: Some(Price::new(108345, 5).unwrap()),
            last_qty: 1000,
            last_px: Some(Price::new(108340, 5).unwrap()),
            cum_qty: 1000,
            leaves_qty: 0,
            avg_px: Some(Price::new(108340, 5).unwrap()),
            text: None,
            ord_rej_reason: None,
            transact_time_us: 1_700_000_000_000_000,
        }
    }

    fn exec_event(reply_seq: u64, poss_dup: bool, duplicate: bool, source: ExecSource) -> Event {
        let fix = encode_exec_report(
            &report(),
            &Header::for_market(Market::Fx, "KUNLUN-ORD", 7, poss_dup, 1_700_000_000_000_000),
        );
        let (meta, decoded) = decode_report(&fix).unwrap();
        Event::Exec(Box::new(ExecEvent {
            reply_seq,
            full_account: fa(),
            poss_resend: meta.poss_dup,
            meta,
            report: decoded,
            trading_day: 20_260_105,
            duplicate,
            source,
            raw: fix.into(),
            recv_ts_us: 0,
        }))
    }

    #[test]
    fn reports_and_duplicates_render_like_the_dialect_fields() {
        let line = render(&exec_event(1, false, false, ExecSource::Live), None).unwrap();
        assert_eq!(line.kind, Some(EventKind::Exec));
        assert_eq!(
            line.text,
            "<< EXEC reply_seq=1 fund=A001 account=0000001 34=7 150=F 39=2 order_id=42 clordid=Nrcrr9idbTdz EURUSD 1 qty=1000 px=1.08345 last=1000@1.08340 cum=1000 leaves=0 avg=1.08340"
        );
        let line = render(&exec_event(2, true, true, ExecSource::Live), None).unwrap();
        assert_eq!(line.kind, Some(EventKind::Dup));
        assert_eq!(
            line.text,
            "<< EXEC [DUPLICATE] [43=Y] reply_seq=2 fund=A001 account=0000001 49=KUNLUN-FX 56=KUNLUN-ORD 34=7 skipped"
        );
        let line = render(&exec_event(3, false, false, ExecSource::Backfill), None).unwrap();
        assert!(
            line.text.starts_with("<< EXEC [BACKFILL] reply_seq=3 "),
            "{}",
            line.text
        );
    }

    #[test]
    fn undecodable_report_is_still_printed() {
        let ev = Event::UndecodableFrame {
            msg_type: MsgType::ExecReport.as_u8(),
            error: "reply_seq 1: invalid FIX report: x".into(),
        };
        let line = render(&ev, None).unwrap();
        assert_eq!(line.kind, Some(EventKind::Exec));
        assert!(line.text.contains("undecodable"), "{}", line.text);
    }

    #[test]
    fn statuses_and_rejects_show_the_client_ref_and_server_clordid() {
        use kunlun_client::common::wire::client::{OrderStatus, Reject};
        let mut s = OrderStatus {
            full_account: fa(),
            order_id: 42,
            client_order_id: "Nrcrr9idbTdz".into(),
            client_ref: 3,
            ord_status: OrdStatus::New,
            reject_code: 0,
            ts_us: 5,
            text: "accepted".into(),
        };
        let line = render(&Event::OrderStatus(s.clone()), None).unwrap();
        assert_eq!(line.kind, Some(EventKind::Status));
        assert_eq!(line.text, "<< STATUS account=A0010000001 ref=3 order_id=42 clordid=Nrcrr9idbTdz 39=0 code=0 ts_us=5 text=\"accepted\"");
        s.order_id = 0;
        s.client_order_id.clear();
        s.ord_status = OrdStatus::Rejected;
        s.reject_code = 5004;
        let line = render(&Event::OrderStatus(s), None).unwrap();
        assert!(
            line.text
                .contains(" ref=3 order_id=0 clordid=- 39=8 code=5004(invalid_quantity) "),
            "{}",
            line.text
        );
        let r = Reject::new(
            RejectCode::OrderNotFound,
            MsgType::Cancel,
            4,
            "original order not found",
        );
        let line = render(&Event::Reject(r), None).unwrap();
        assert_eq!(line.kind, Some(EventKind::Reject));
        assert_eq!(
            line.text,
            "<< REJECT code=5006(order_not_found) ref_type=0x11 ref=4 text=\"original order not found\""
        );
    }

    #[test]
    fn statuses_of_the_off_hours_queue_are_marked() {
        use kunlun_client::common::wire::client::OrderStatus;
        let status = |client_ref, ord_status, reject_code, text: &str| {
            let s = OrderStatus {
                full_account: fa(),
                order_id: 70_000,
                client_order_id: "Nrcrr9idbTq1".into(),
                client_ref,
                ord_status,
                reject_code,
                ts_us: 5,
                text: text.into(),
            };
            render(&Event::OrderStatus(s), None).unwrap().text
        };
        assert_eq!(
            status(3, OrdStatus::PendingNew, 0, "queued release_at=2026-11-05T09:29:00+08:00 day=20261105"),
            "<< STATUS [QUEUED until 2026-11-05 09:29:00 +08:00 (day 20261105)] account=A0010000001 ref=3 order_id=70000 clordid=Nrcrr9idbTq1 39=A code=0 ts_us=5 text=\"queued release_at=2026-11-05T09:29:00+08:00 day=20261105\""
        );
        let amended = status(
            0,
            OrdStatus::PendingNew,
            0,
            "queued release_at=2026-11-06T09:29:00+08:00 day=20261106 replaced",
        );
        assert!(amended.starts_with("<< STATUS [QUEUED until 2026-11-06 09:29:00 +08:00 (day 20261106) replaced] account=A0010000001 ref=0 "), "{amended}");
        assert!(status(0, OrdStatus::Canceled, 0, "canceled in queue")
            .starts_with("<< STATUS [CANCELED IN QUEUE] account="));
        assert!(
            status(0, OrdStatus::Expired, 0, "expired in queue: not_released_in_window")
                .starts_with("<< STATUS [EXPIRED IN QUEUE not_released_in_window] account=")
        );
        let rejected = status(0, OrdStatus::Rejected, 5010, "release: 600519 not allowed");
        assert!(
            rejected.starts_with("<< STATUS [RELEASE REJECTED] account=A0010000001 ref=0 order_id=70000 "),
            "{rejected}"
        );
        assert!(rejected.contains(" 39=8 code=5010(risk_rejected) "), "{rejected}");
        // Other statuses, and a queued text the SDK cannot read, carry no mark.
        assert!(status(0, OrdStatus::New, 0, "accepted").starts_with("<< STATUS account="));
        assert!(status(1, OrdStatus::PendingNew, 0, "queued release_at=soon").starts_with("<< STATUS account="));
    }

    #[test]
    fn announcements_print_their_code_text_and_end() {
        use kunlun_client::common::wire::client::Notification;
        let text = r#"{"v":1,"id":17,"rev":1,"occ":null,"state":"active","flash":false,"code":1001,"slug":"maintenance_upgrade","cat":"maintenance","sev":"warning","start_ms":1794990000000,"end_ms":1794990300000,"params":{"minutes":"5"},"texts":{"zh-CN":"系统维护升级中，预计 5 分钟后恢复。","en":"System maintenance and upgrade in progress; expected back in about 5 minutes."}}"#;
        let n = |text: &str| {
            Event::Notification(Notification {
                kind: 8,
                market: None,
                ts_ms: 1,
                text: text.into(),
            })
        };
        let line = render(&n(text), None).unwrap();
        assert_eq!(line.kind, Some(EventKind::Notify));
        assert_eq!(line.text, "== announcement #17 A1001 [maintenance/warning] System maintenance and upgrade in progress; expected back in about 5 minutes. (until 16:25)");
        let ended = text
            .replace("\"rev\":1", "\"rev\":2")
            .replace("\"active\"", "\"ended\"");
        assert_eq!(render(&n(&ended), None).unwrap().text, "== announcement #17 ended");
        // One day of a daily one, a text in Chinese only over two lines, an end on another day.
        let daily = r#"{"v":1,"id":9,"rev":1,"occ":"2026-11-18","state":"active","code":9000,"slug":"custom","cat":"general","sev":"info","start_ms":1794990000000,"end_ms":1795080000000,"texts":{"zh-CN":"第一行\n第二行"}}"#;
        assert_eq!(
            render(&n(daily), None).unwrap().text,
            "== announcement #9@2026-11-18 A9000 [general/info] 第一行 / 第二行 (until 11-19 17:20)"
        );
        // Instant: no end. Unreadable: a plain notification.
        let flash = text
            .replace("\"flash\":false", "\"flash\":true")
            .replace("\"end_ms\":1794990300000", "\"end_ms\":null");
        assert!(render(&n(&flash), None).unwrap().text.ends_with("about 5 minutes."));
        assert!(render(&n("maintenance at 16:00"), None)
            .unwrap()
            .text
            .starts_with("<< NOTIFY kind=8"));
    }

    #[test]
    fn login_uses_the_server_text() {
        let r = LoginResponse {
            accepted: true,
            reject_code: 0,
            full_account: fa(),
            session_id: 9,
            server_time_ms: 1,
            text: "login successful".into(),
        };
        let ev = Event::LoggedIn {
            session_id: 9,
            server_time_ms: 1,
            reconnect: false,
        };
        let line = render(&ev, Some(&r)).unwrap();
        assert_eq!(line.kind, Some(EventKind::Login));
        assert_eq!(
            line.text,
            "<< LOGIN ok account=A0010000001 session_id=9 text=\"login successful\""
        );
        let rejected = LoginResponse {
            accepted: false,
            reject_code: 2200,
            text: "login failed".into(),
            ..r
        };
        assert_eq!(
            login_line(&rejected),
            "<< LOGIN rejected account=A0010000001 code=2200(login_failed) text=\"login failed\""
        );
    }

    #[test]
    fn assembled_queries_render_as_one_answer() {
        let snapshot = OrderSnapshot {
            order_id: 7,
            client_order_id: "NW000000001x".into(),
            market: Market::Fx,
            symbol: "EURUSD".into(),
            side: Side::Sell,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Ioc,
            price: Price::new(12, 1).unwrap(),
            qty: 1000,
            cum_qty: 0,
            leaves_qty: 1000,
            ord_status: OrdStatus::New,
            updated_us: 1,
            avg_px: None,
        };
        let filled = OrderSnapshot {
            order_id: 8,
            client_order_id: "NW000000001y".into(),
            cum_qty: 1000,
            leaves_qty: 0,
            ord_status: OrdStatus::Filled,
            avg_px: Some(Price::new(11_995, 4).unwrap()),
            ..snapshot.clone()
        };
        let result = |kind, status, orders| QueryResult {
            request_id: 3,
            kind,
            status,
            orders,
            replies: Vec::new(),
            positions: Vec::new(),
            intraday: Vec::new(),
            rounds: Vec::new(),
            drawdowns: Vec::new(),
            pnl: Vec::new(),
            pnl_drawdowns: Vec::new(),
            order_pnls: Vec::new(),
            targets: Vec::new(),
            cash: Vec::new(),
            risk_plan: None,
            tasks: None,
            parts: 2,
        };
        let ev = Event::QueryResult {
            request_id: 3,
            result: Ok(result(QueryKind::Orders, 0, vec![snapshot, filled])),
        };
        let line = render(&ev, None).unwrap();
        assert_eq!(line.kind, Some(EventKind::Query));
        assert_eq!(
            line.text,
            "<< QUERY request_id=3 status=0 last=true orders=2\n     order_id=7 clordid=NW000000001x EURUSD 2 1000@1.2 cum=0 leaves=1000 avg=- 39=0\n     order_id=8 clordid=NW000000001y EURUSD 2 1000@1.2 cum=1000 leaves=0 avg=1.1995 39=2"
        );
        let ev = Event::QueryResult {
            request_id: 3,
            result: Ok(result(QueryKind::Order(9), 5006, Vec::new())),
        };
        assert_eq!(
            render(&ev, None).unwrap().text,
            "<< QUERY request_id=3 status=5006(order_not_found) last=true body=empty"
        );
        let ev = Event::QueryResult {
            request_id: 3,
            result: Ok(result(QueryKind::RepliesSinceSeq(0), 0, Vec::new())),
        };
        assert_eq!(
            render(&ev, None).unwrap().text,
            "<< QUERY request_id=3 status=0 last=true replies=0"
        );

        // Position answers: one line per row with exact amounts.
        use kunlun_client::{Ccy, MarkKind, OrderPnlSnapshot, PnlSnapshot, PositionSnapshot, TradeClass};
        let f = PnlAmounts {
            day_pnl: "2000".parse().unwrap(),
            fee: "511".parse().unwrap(),
            day_net: "1489".parse().unwrap(),
            ..PnlAmounts::default()
        };
        let mut r = result(QueryKind::Positions, 0, Vec::new());
        r.positions.push(PositionSnapshot {
            market: Market::CnA,
            symbol: "600519".into(),
            trade_class: TradeClass::Cash,
            ccy: Ccy::CNY,
            trading_day: 20261030,
            q_open: 0,
            qty: 100,
            lots: 1,
            cost: "170170".parse().unwrap(),
            avg_cost: Some(Price::new(17_017_000, 4).unwrap()),
            avg_px: Some(Price::new(17_000_000, 4).unwrap()),
            mark: Some(Price::new(171_000, 2).unwrap()),
            mark_kind: MarkKind::LastTrade,
            mark_ts_us: 1,
            mark_stale: false,
            prev_close: None,
            fifo_rev: 0,
            figures: f,
        });
        let snapshot = r.positions[0].clone();
        let text = render(
            &Event::QueryResult {
                request_id: 3,
                result: Ok(r),
            },
            None,
        )
        .unwrap()
        .text;
        assert!(
            text.starts_with(
                "<< QUERY request_id=3 status=0 last=true positions=1\n     cna 600519 cash CNY day=20261030 qty=100 q_open=0 lots=1 cost=170170 avg_cost=1701.7000 lc=0 since=- ended_lc=0 avg_px=1700.0000 mark=1710.00(last_trade) prev_close=- fifo_rev=0 day_pnl=2000 "
            ),
            "{text}"
        );
        assert!(text.contains(" fee=511 tax=0 day_net=1489 "), "{text}");
        assert!(
            text.ends_with("\n       mdd=- mdd_pct=- rf=- dd_since=- peak=- base=- ended_mdd=-"),
            "an answer without drawdowns: {text}"
        );
        // With the rounds: a round since the day with its closes, a position held before tracking
        // started without closes, and a flat position whose round ended on the day.
        use kunlun_client::RoundCosts;
        let mut r = result(QueryKind::PositionsCosts, 0, Vec::new());
        let running = RoundCosts {
            since_day: 20261030,
            lc: Some("1708.290000".parse().unwrap()),
            lc_qty: 100,
            lc_amt: "171000".parse().unwrap(),
            lc_fee: "171".parse().unwrap(),
            ..RoundCosts::default()
        };
        let ended = RoundCosts {
            ended_lc: Some("10.497500".parse().unwrap()),
            ended_qty: 1_000,
            ..RoundCosts::default()
        };
        r.positions = vec![
            snapshot.clone(),
            PositionSnapshot {
                symbol: "300750".into(),
                ..snapshot.clone()
            },
            PositionSnapshot {
                symbol: "000001".into(),
                qty: 0,
                lots: 0,
                avg_cost: None,
                ..snapshot
            },
        ];
        r.rounds = vec![Some(running), Some(RoundCosts::default()), Some(ended)];
        let text = render(
            &Event::QueryResult {
                request_id: 3,
                result: Ok(r),
            },
            None,
        )
        .unwrap()
        .text;
        // The position lines, without the drawdown line under each.
        let costs: Vec<&str> = text
            .lines()
            .skip(1)
            .filter(|l| l.contains(" avg_cost="))
            .map(|l| &l[l.find("avg_cost=").unwrap()..l.find(" avg_px=").unwrap()])
            .collect();
        assert_eq!(
            costs,
            [
                "avg_cost=1701.7000 lc=1708.290000 since=20261030 ended_lc=0",
                "avg_cost=1701.7000 lc=0 since=0 ended_lc=0",
                "avg_cost=0 lc=0 since=- ended_lc=10.497500",
            ],
            "{text}"
        );
        let mut r = result(QueryKind::AccountPnl, 0, Vec::new());
        r.pnl.push(PnlSnapshot {
            market: Market::Fx,
            ccy: Ccy::USD,
            trading_day: 20261030,
            positions: 2,
            figures: f,
        });
        let text = render(
            &Event::QueryResult {
                request_id: 3,
                result: Ok(r),
            },
            None,
        )
        .unwrap()
        .text;
        assert!(
            text.starts_with(
                "<< QUERY request_id=3 status=0 last=true pnl=1\n     fx USD day=20261030 positions=2 day_pnl=2000 "
            ),
            "{text}"
        );
        assert!(
            text.ends_with(" cum_tax=0 mdd=- mdd_pct=- rf=- dd_since=-"),
            "an answer without drawdowns: {text}"
        );
        let mut r = result(QueryKind::OrderPnls(0), 0, Vec::new());
        let carry = OrderPnlSnapshot {
            order_id: 0,
            trading_day: 20261030,
            market: Market::CnA,
            symbol: "600519".into(),
            trade_class: TradeClass::Cash,
            ccy: Ccy::CNY,
            side: None,
            ord_status: None,
            order_qty: 0,
            cum_qty: 0,
            fill_qty: 0,
            fill_amt: "0".parse().unwrap(),
            open_qty: 100,
            open_cost: "170170".parse().unwrap(),
            mark: None,
            mark_kind: MarkKind::None,
            figures: f,
        };
        let order = OrderPnlSnapshot {
            order_id: 9002,
            side: Some(Side::Sell),
            ord_status: Some(OrdStatus::Filled),
            order_qty: 100,
            cum_qty: 100,
            fill_qty: 100,
            ..carry.clone()
        };
        r.order_pnls = vec![carry, order];
        let text = render(
            &Event::QueryResult {
                request_id: 3,
                result: Ok(r),
            },
            None,
        )
        .unwrap()
        .text;
        assert!(
            text.contains("order_pnls=2\n     carry cna 600519 cash CNY day=20261030 filled=0 "),
            "{text}"
        );
        assert!(
            text.contains("\n     order_id=9002 2 39=2 qty=100 cum=100 cna 600519 "),
            "{text}"
        );
        let ev = Event::QueryResult {
            request_id: 3,
            result: Ok(result(QueryKind::OrderPnls(7), 6003, Vec::new())),
        };
        assert_eq!(
            render(&ev, None).unwrap().text,
            "<< QUERY request_id=3 status=6003(downstream_unavailable) last=true body=empty"
        );

        // Targets: one line per symbol with the day's totals and the progress.
        use kunlun_client::{Amount, CashSnapshot, TargetSource};
        let units = Amount::from_units;
        let target = TargetSnapshot {
            market: Market::CnA,
            symbol: "600519".into(),
            ccy: Ccy::CNY,
            trading_day: 20261106,
            side: Some(Side::Buy),
            amount: units(3_000_000),
            rev: 4,
            set_us: 1_793_930_112_000_000,
            set_session_id: 7_340_032_000_001,
            source: TargetSource::Client,
            prev_side: Some(Side::Buy),
            prev_amount: units(2_000_000),
            legs_day: 20261106,
            day_buy_qty: 1_000,
            day_buy_amt: units(1_705_000),
            day_sell_qty: 200,
            day_sell_amt: units(342_400),
            note: "分三天建仓".into(),
        };
        let untargeted = TargetSnapshot {
            symbol: "000001".into(),
            side: None,
            amount: Amount::ZERO,
            rev: 0,
            set_us: 0,
            set_session_id: 0,
            source: TargetSource::None,
            prev_side: None,
            prev_amount: Amount::ZERO,
            day_buy_qty: 0,
            day_buy_amt: Amount::ZERO,
            day_sell_qty: 0,
            day_sell_amt: Amount::ZERO,
            note: String::new(),
            ..target.clone()
        };
        let mut r = result(QueryKind::Targets, 0, Vec::new());
        r.targets = vec![target.clone(), untargeted];
        assert_eq!(
            render(&Event::QueryResult { request_id: 3, result: Ok(r) }, None).unwrap().text,
            "<< QUERY request_id=3 status=0 last=true targets=2\
             \n     cna 600519 CNY day=20261106 target=buy amount=3000000 rev=4 source=client set_us=1793930112000000 session_id=7340032000001 prev=buy prev_amount=2000000 legs_day=20261106 bought=1000/1705000 sold=200/342400 done=45.42% note=\"分三天建仓\"\
             \n     cna 000001 CNY day=20261106 target=- amount=0 rev=0 source=none set_us=0 session_id=0 prev=- prev_amount=0 legs_day=20261106 bought=0/0 sold=0/0 done=-"
        );
        // A conflict prints the current target with the status; a refusal has no row.
        let mut r = result(QueryKind::Targets, 5013, Vec::new());
        r.targets = vec![target.clone()];
        let text = render(
            &Event::QueryResult {
                request_id: 3,
                result: Ok(r),
            },
            None,
        )
        .unwrap()
        .text;
        assert!(text.starts_with("<< QUERY request_id=3 status=5013(target_conflict) last=true targets=1\n     cna 600519 CNY day=20261106 target=buy "), "{text}");
        let ev = Event::QueryResult {
            request_id: 3,
            result: Ok(result(QueryKind::Targets, 5014, Vec::new())),
        };
        assert_eq!(
            render(&ev, None).unwrap().text,
            "<< QUERY request_id=3 status=5014(target_rejected) last=true body=empty"
        );
        let ev = Event::QueryResult {
            request_id: 3,
            result: Ok(result(QueryKind::Targets, 0, Vec::new())),
        };
        assert_eq!(
            render(&ev, None).unwrap().text,
            "<< QUERY request_id=3 status=0 last=true targets=0"
        );

        // Cash: one line per currency.
        let mut r = result(QueryKind::AccountCash, 0, Vec::new());
        r.cash.push(CashSnapshot {
            ccy: Ccy::CNY,
            transfers: units(10_000_000),
            flows: "-1362648.73".parse().unwrap(),
            cash: "8637351.27".parse().unwrap(),
            orders: units(342_000),
            margin: Amount::ZERO,
            recallable: "8295351.27".parse().unwrap(),
        });
        assert_eq!(
            render(&Event::QueryResult { request_id: 3, result: Ok(r) }, None).unwrap().text,
            "<< QUERY request_id=3 status=0 last=true cash=1\n     CNY transfers=10000000 flows=-1362648.73 cash=8637351.27 orders=342000 margin=0 recallable=8295351.27"
        );
        let ev = Event::QueryResult {
            request_id: 3,
            result: Ok(result(QueryKind::AccountCash, 4004, Vec::new())),
        };
        assert_eq!(
            render(&ev, None).unwrap().text,
            "<< QUERY request_id=3 status=4004(unsupported_message) last=true body=empty"
        );

        // The risk plan: the header, one line per pool, one line per symbol.
        use kunlun_client::{
            QtyUnit, RiskMode, RiskPlanHeader, RiskPlanMarket, RiskPlanPool, RiskPlanSymbol, SettingSource,
        };
        let pool = RiskPlanPool {
            ccy: Ccy::CNY,
            base_cash: units(1_000_000),
            adj_margin: Amount::ZERO,
            adj_funding: units(-200_000),
            limit_input: LimitInput::Pct { bp: 7_500 },
            limit: units(600_000),
            used: "507850.00".parse().unwrap(),
            remaining: "92150.00".parse().unwrap(),
            source: SettingSource::Manager,
            set_us: 7,
            clamped: false,
            markets: vec![Market::CnA],
        };
        let held = RiskPlanSymbol {
            market: Market::CnA,
            mode: RiskMode::Enforce,
            symbol: "600519".into(),
            qty_unit: QtyUnit::Shares,
            base_qty: 2_000,
            lower: 1_000,
            upper: 3_000,
            lower_input: LevelBound::Pct { bp: -5_000 },
            upper_input: LevelBound::Pct { bp: 5_000 },
            qty_now: 2_300,
            working_buy: 300,
            working_sell: 0,
            sellable: Some(800),
            source: SettingSource::Default,
            set_us: 0,
        };
        let short = RiskPlanSymbol {
            market: Market::Fx,
            mode: RiskMode::Shadow,
            symbol: "USDJPY".into(),
            qty_unit: QtyUnit::BaseUnits,
            base_qty: -100_000,
            lower: -200_000,
            upper: 0,
            lower_input: LevelBound::Qty { qty: -200_000 },
            upper_input: LevelBound::Pct { bp: 1_250 },
            qty_now: -150_000,
            working_buy: 0,
            working_sell: 10_000,
            sellable: None,
            source: SettingSource::Manager,
            set_us: 9,
        };
        let plan = RiskPlan {
            header: RiskPlanHeader {
                day: Some("2026-11-10".parse().unwrap()),
                ready: true,
                synced_us: 5,
                version: 8,
            },
            markets: vec![
                RiskPlanMarket {
                    market: Market::Fx,
                    mode: RiskMode::Shadow,
                    ready: false,
                },
                RiskPlanMarket {
                    market: Market::CnA,
                    mode: RiskMode::Enforce,
                    ready: true,
                },
            ],
            pools: vec![pool],
            symbols: vec![held, short.clone()],
        };
        let mut r = result(QueryKind::RiskPlan, 0, Vec::new());
        r.risk_plan = Some(plan.clone());
        assert_eq!(
            render(&Event::QueryResult { request_id: 3, result: Ok(r) }, None).unwrap().text,
            "<< QUERY request_id=3 status=0 last=true plan day=2026-11-10 ready=1 synced_us=5 version=8 markets=2 pools=1 symbols=2\
             \n     fx mode=shadow ready=0\
             \n     cna mode=enforce ready=1\
             \n     CNY base=1000000 adj_margin=0 adj_funding=-200000 limit_input=75% limit=600000 used=507850 remaining=92150 source=manager set_us=7 clamped=0 markets=cna\
             \n     cna 600519 mode=enforce base=2000 lower=1000 upper=3000 lower_input=-50% upper_input=+50% qty_now=2300 wb=300 ws=0 buyable=400 can_sell=800 sellable=800 source=default set_us=0\
             \n     fx USDJPY mode=shadow base=-100000 lower=-200000 upper=0 lower_input=-200000 upper_input=+12.5% qty_now=-150000 wb=0 ws=10000 buyable=150000 can_sell=40000 sellable=- source=manager set_us=9"
        );
        // Levels given as 0 set none: written so, and nothing to buy or sell up to.
        let open = RiskPlanSymbol {
            lower: i64::MIN,
            upper: i64::MAX,
            lower_input: LevelBound::NONE,
            upper_input: LevelBound::Pct { bp: 0 },
            ..short.clone()
        };
        let mut r = result(QueryKind::RiskPlan, 0, Vec::new());
        r.risk_plan = Some(RiskPlan {
            symbols: vec![open],
            ..plan.clone()
        });
        let text = render(
            &Event::QueryResult {
                request_id: 4,
                result: Ok(r),
            },
            None,
        )
        .unwrap()
        .text;
        assert!(text.contains("fx USDJPY mode=shadow base=-100000 lower=none upper=none lower_input=none upper_input=none qty_now=-150000 wb=0 ws=10000 buyable=none can_sell=none"), "{text}");
        // Before the first risk day, and without risk control.
        let mut r = result(QueryKind::RiskPlan, 0, Vec::new());
        r.risk_plan = Some(RiskPlan {
            header: RiskPlanHeader {
                day: None,
                ready: false,
                synced_us: 0,
                version: 0,
            },
            markets: vec![],
            pools: vec![],
            symbols: vec![],
        });
        assert_eq!(
            render(&Event::QueryResult { request_id: 3, result: Ok(r) }, None).unwrap().text,
            "<< QUERY request_id=3 status=0 last=true plan day=- ready=0 synced_us=0 version=0 markets=0 pools=0 symbols=0"
        );
        let ev = Event::QueryResult {
            request_id: 3,
            result: Ok(result(QueryKind::RiskPlan, 4004, Vec::new())),
        };
        assert_eq!(
            render(&ev, None).unwrap().text,
            "<< QUERY request_id=3 status=4004(unsupported_message) last=true body=empty"
        );
        for (bp, signed, want) in [
            (5_000, false, "50%"),
            (1_250, false, "12.5%"),
            (1, false, "0.01%"),
            (-5_000, true, "-50%"),
            (2_005, true, "+20.05%"),
            (0, true, "0%"),
        ] {
            assert_eq!(bp_text(bp, signed), want);
        }
    }

    #[test]
    fn drawdowns_are_read_at_the_rows_own_pnl_to_date() {
        use kunlun_client::{DrawdownEnded, MarkKind, PnlSnapshot, TradeClass};
        let a = |s: &str| -> Amount { s.parse().unwrap() };
        let window = |since_day, base: &str, peak: &str, mdd: &str| DrawdownWindow {
            since_day,
            base: a(base),
            peak: a(peak),
            mdd: a(mdd),
        };
        let ended = |mdd: &str, pnl: &str| {
            Some(DrawdownEnded {
                mdd: a(mdd),
                pnl: a(pnl),
            })
        };
        let pnl_to_date = |cum_realized: &str, unrealized: &str| PnlAmounts {
            cum_realized: a(cum_realized),
            unrealized: a(unrealized),
            ..PnlAmounts::default()
        };
        let answer = |kind| QueryResult {
            request_id: 4,
            kind,
            status: 0,
            orders: Vec::new(),
            replies: Vec::new(),
            positions: Vec::new(),
            intraday: Vec::new(),
            rounds: Vec::new(),
            drawdowns: Vec::new(),
            pnl: Vec::new(),
            pnl_drawdowns: Vec::new(),
            order_pnls: Vec::new(),
            targets: Vec::new(),
            cash: Vec::new(),
            risk_plan: None,
            tasks: None,
            parts: 1,
        };
        let position = |market, symbol: &str, ccy, qty, figures| PositionSnapshot {
            market,
            symbol: symbol.into(),
            trade_class: TradeClass::Cash,
            ccy,
            trading_day: 20261124,
            q_open: qty,
            qty,
            lots: u32::from(qty != 0),
            cost: Amount::ZERO,
            avg_cost: None,
            avg_px: None,
            mark: None,
            mark_kind: MarkKind::LastTrade,
            mark_ts_us: 1,
            mark_stale: false,
            prev_close: None,
            fifo_rev: 0,
            figures,
        };
        let cash = |ccy, transfers: &str| CashSnapshot {
            ccy,
            transfers: a(transfers),
            flows: Amount::ZERO,
            cash: a(transfers),
            orders: Amount::ZERO,
            margin: Amount::ZERO,
            recallable: a(transfers),
        };
        let deposits = Deposits::of(&[cash(Ccy::CNY, "1000000")]);
        assert_eq!(
            (deposits.get(Ccy::CNY), deposits.get(Ccy::USD)),
            (Some(a("1000000")), None)
        );

        let mut r = answer(QueryKind::PositionsDrawdown);
        r.positions = vec![
            // Held during the day: the round started at 0, P&L to date -1,040.90 at the mark.
            position(Market::CnA, "600000", Ccy::CNY, 5000, pnl_to_date("1464.1", "-2505")),
            // Bought again on the day after a round ended: a drawdown of 3.03 rounds to 0.00%.
            position(Market::CnA, "600001", Ccy::CNY, 3000, pnl_to_date("1429.1", "-3.03")),
            // Flat: its round ended on the trading day.
            position(Market::CnA, "600002", Ccy::CNY, 0, pnl_to_date("1429.1", "0")),
            // Held, not measured yet.
            position(Market::CnA, "600003", Ccy::CNY, 100, pnl_to_date("0", "50")),
            // Another currency without deposits: no percentage, the recovery factor by amount.
            position(Market::Fx, "EURUSD", Ccy::USD, 100_000, pnl_to_date("0", "-3.03")),
        ];
        r.drawdowns = vec![
            DrawdownTrack {
                window: Some(window(20261119, "0", "5459.1", "6000")),
                ended: None,
            },
            DrawdownTrack {
                window: Some(window(20261124, "1429.1", "1429.1", "0")),
                ended: ended("6000", "1429.1"),
            },
            DrawdownTrack {
                window: None,
                ended: ended("6000", "1429.1"),
            },
            DrawdownTrack::default(),
            DrawdownTrack {
                window: Some(window(20261124, "0", "0", "0")),
                ended: None,
            },
        ];
        let lines = |text: &str| -> Vec<String> {
            text.lines()
                .filter_map(|l| l.strip_prefix("       "))
                .map(str::to_string)
                .collect()
        };
        let ev = Event::QueryResult {
            request_id: 4,
            result: Ok(r.clone()),
        };
        let text = render_with(&ev, None, Some(&deposits)).unwrap().text;
        assert!(
            text.contains("\n     cna 600000 cash CNY day=20261124 qty=5000 q_open=5000 "),
            "{text}"
        );
        assert!(text.contains(" cum_tax=0\n       mdd=6500 mdd_pct=0.65% rf=-0.16 dd_since=20261119 peak=5459.1 base=0 ended_mdd=-\n     cna 600001 "), "{text}");
        assert_eq!(
            lines(&text),
            [
                "mdd=6500 mdd_pct=0.65% rf=-0.16 dd_since=20261119 peak=5459.1 base=0 ended_mdd=-",
                "mdd=3.03 mdd_pct=0.00% rf=0.00 dd_since=20261124 peak=1429.1 base=1429.1 ended_mdd=6000",
                "mdd=0 mdd_pct=0.00% rf=0.00 dd_since=- peak=- base=- ended_mdd=6000",
                "mdd=- mdd_pct=- rf=- dd_since=- peak=- base=- ended_mdd=-",
                "mdd=3.03 mdd_pct=- rf=-1.00 dd_since=20261124 peak=0 base=0 ended_mdd=-",
            ],
            "{text}"
        );
        // Without deposits (no cash answer, or deposits not above zero) there is no percentage, and
        // the recovery factor is 0.00 only for a max drawdown of zero.
        for d in [None, Some(Deposits::of(&[cash(Ccy::CNY, "0")]))] {
            let text = render_with(&ev, None, d.as_ref()).unwrap().text;
            assert_eq!(
                lines(&text)[..3],
                [
                    "mdd=6500 mdd_pct=- rf=-0.16 dd_since=20261119 peak=5459.1 base=0 ended_mdd=-",
                    "mdd=3.03 mdd_pct=- rf=-1.00 dd_since=20261124 peak=1429.1 base=1429.1 ended_mdd=6000",
                    "mdd=0 mdd_pct=- rf=0.00 dd_since=- peak=- base=- ended_mdd=6000",
                ],
                "{d:?}"
            );
        }
        // A server that predates the drawdowns answers without them: nothing to show, flat or not.
        r.drawdowns.clear();
        let text = render_with(
            &Event::QueryResult {
                request_id: 4,
                result: Ok(r),
            },
            None,
            Some(&deposits),
        )
        .unwrap()
        .text;
        assert_eq!(
            lines(&text),
            vec!["mdd=- mdd_pct=- rf=- dd_since=- peak=- base=- ended_mdd=-"; 5],
            "{text}"
        );

        // The account's rows: the window read at the row's P&L to date; none before the first close.
        let mut r = answer(QueryKind::AccountPnlDrawdown);
        r.pnl = vec![
            PnlSnapshot {
                market: Market::CnA,
                ccy: Ccy::CNY,
                trading_day: 20261124,
                positions: 1,
                figures: pnl_to_date("1464.1", "-2505"),
            },
            PnlSnapshot {
                market: Market::Fx,
                ccy: Ccy::USD,
                trading_day: 20261123,
                positions: 1,
                figures: pnl_to_date("0", "-3.03"),
            },
        ];
        r.pnl_drawdowns = vec![Some(window(20261119, "0", "5459.1", "6000")), None];
        let ev = Event::QueryResult {
            request_id: 4,
            result: Ok(r.clone()),
        };
        let text = render_with(&ev, None, Some(&deposits)).unwrap().text;
        let rows: Vec<&str> = text.lines().skip(1).collect();
        assert!(
            rows[0].starts_with("     cna CNY day=20261124 positions=1 day_pnl=0 "),
            "{text}"
        );
        assert!(
            rows[0].ends_with(
                " cum_realized=1464.1 cum_fee=0 cum_tax=0 mdd=6500 mdd_pct=0.65% rf=-0.16 dd_since=20261119"
            ),
            "{text}"
        );
        assert!(
            rows[1].ends_with(" cum_tax=0 mdd=- mdd_pct=- rf=- dd_since=-"),
            "{text}"
        );
        // The account at the close: the P&L since the start day over the max drawdown.
        r.pnl.truncate(1);
        r.pnl[0].figures = pnl_to_date("1429.1", "-303.03");
        let text = render_with(
            &Event::QueryResult {
                request_id: 4,
                result: Ok(r),
            },
            None,
            Some(&deposits),
        )
        .unwrap()
        .text;
        assert!(
            text.ends_with(" mdd=6000 mdd_pct=0.60% rf=0.19 dd_since=20261119"),
            "{text}"
        );
    }

    #[test]
    fn tasks_print_one_line_each_with_their_judgement() {
        use kunlun_client::{
            Ccy, EvalBasis, Goal, GoalCheck, GoalChecks, GoalCmp, MarkKind, PrevGoals, TaskStatus, TasksHeader,
        };
        let day = |s: &str| s.parse().unwrap();
        let answer = |kind, status| QueryResult {
            request_id: 3,
            kind,
            status,
            orders: Vec::new(),
            replies: Vec::new(),
            positions: Vec::new(),
            intraday: Vec::new(),
            rounds: Vec::new(),
            drawdowns: Vec::new(),
            pnl: Vec::new(),
            pnl_drawdowns: Vec::new(),
            order_pnls: Vec::new(),
            targets: Vec::new(),
            cash: Vec::new(),
            risk_plan: None,
            tasks: None,
            parts: 1,
        };
        let judged = TaskEntry {
            task_id: 12,
            rev: 3,
            rev_us: 1,
            changed: vec![TaskField::Goals, TaskField::Deadline],
            substantive: true,
            market: Market::CnA,
            symbol: "600519".into(),
            symbol_name: Some("贵州茅台".into()),
            ccy: Ccy::CNY,
            goals: TaskGoals {
                qty: Some(Goal::new(GoalCmp::Gte, 20_000)),
                avg_cost: Some(Goal::new(GoalCmp::Lte, Price::new(165_000, 2).unwrap())),
                ..TaskGoals::default()
            },
            prev: Some(PrevGoals {
                rev: 2,
                goals: TaskGoals {
                    qty: Some(Goal::new(GoalCmp::Gte, 15_000)),
                    ..TaskGoals::default()
                },
                deadline: day("2026-11-13"),
            }),
            deadline: day("2026-11-15"),
            last_trading_day: Some(day("2026-11-13")),
            note: Some("分三天建仓".into()),
            status: TaskStatus::InProgress,
            status_rev: 3,
            judged_from: day("2026-11-12"),
            assigned_us: 2,
            ended_us: None,
            created_by: "mgr_a001".into(),
            last_eval: Some(TaskEval {
                day: day("2026-11-12"),
                rev: 2,
                at_us: 3,
                basis: EvalBasis::DayOpen,
                status: TaskStatus::InProgress,
                late: false,
                cost_exact: true,
                qty: 12_000,
                value: Some("20400000".parse().unwrap()),
                avg_cost: Some("1630.407500".parse().unwrap()),
                mark: Some("1700.00".parse().unwrap()),
                mark_kind: MarkKind::Close,
                mark_ts_us: 4,
                goals: GoalChecks {
                    qty: Some(GoalCheck {
                        diff: Some(8_000),
                        met: false,
                    }),
                    avg_cost: Some(GoalCheck {
                        diff: Some("19.592500".parse().unwrap()),
                        met: true,
                    }),
                    ..GoalChecks::default()
                },
            }),
        };
        let done = TaskEntry {
            task_id: 15,
            rev: 1,
            changed: vec![],
            substantive: false,
            symbol: "000001".into(),
            symbol_name: None,
            goals: TaskGoals {
                value: Some(Goal::new(GoalCmp::Gte, "30000000".parse().unwrap())),
                ..TaskGoals::default()
            },
            prev: None,
            last_trading_day: None,
            note: None,
            status: TaskStatus::Achieved,
            status_rev: 1,
            ended_us: Some(9),
            last_eval: None,
            ..judged.clone()
        };
        let tasks = Tasks {
            header: TasksHeader {
                generation: 1234,
                published_us: 5,
                last_eval_day: Some(day("2026-11-12")),
            },
            entries: vec![judged, done],
        };
        let mut r = answer(QueryKind::Tasks, 0);
        r.tasks = Some(Box::new(tasks));
        assert_eq!(
            render(&Event::QueryResult { request_id: 3, result: Ok(r) }, None).unwrap().text,
            "<< QUERY request_id=3 status=0 last=true tasks generation=1234 published_us=5 last_eval_day=2026-11-12 count=2\
             \n     task=12 rev=3 cna 600519 name=贵州茅台 status=in_progress status_rev=3 goals=qty>=20000,avg_cost<=1650.00 deadline=2026-11-15 last_trading_day=2026-11-13 judged_from=2026-11-12 changed=goals,deadline substantive=1 prev=r2:qty>=15000@2026-11-13 created_by=mgr_a001 assigned_us=2 ended_us=- note=\"分三天建仓\"\
             \n       eval day=2026-11-12 rev=2 status=in_progress late=0 cost_exact=1 qty=12000 value=20400000 avg_cost=1630.407500 mark=1700.00(close) checks=qty:8000:unmet,avg_cost:19.592500:met\
             \n     task=15 rev=1 cna 000001 name=- status=achieved status_rev=1 goals=value>=30000000 deadline=2026-11-15 last_trading_day=- judged_from=2026-11-12 changed=- substantive=0 prev=- created_by=mgr_a001 assigned_us=2 ended_us=9 note=\"\""
        );
        // An account without tasks, and a server that does not serve them.
        let mut r = answer(QueryKind::Tasks, 0);
        r.tasks = Some(Box::new(Tasks {
            header: TasksHeader {
                generation: 7,
                published_us: 1,
                last_eval_day: None,
            },
            entries: vec![],
        }));
        assert_eq!(
            render(
                &Event::QueryResult {
                    request_id: 3,
                    result: Ok(r)
                },
                None
            )
            .unwrap()
            .text,
            "<< QUERY request_id=3 status=0 last=true tasks generation=7 published_us=1 last_eval_day=- count=0"
        );
        let ev = Event::QueryResult {
            request_id: 3,
            result: Ok(answer(QueryKind::Tasks, 4004)),
        };
        assert_eq!(
            render(&ev, None).unwrap().text,
            "<< QUERY request_id=3 status=4004(unsupported_message) last=true body=empty"
        );
        let ev = Event::QueryResult {
            request_id: 3,
            result: Ok(answer(QueryKind::Tasks, 0)),
        };
        assert_eq!(
            render(&ev, None).unwrap().text,
            "<< QUERY request_id=3 status=0 last=true body=empty",
            "items that formed no answer"
        );
        assert_eq!(goals_text(&TaskGoals::default()), "-");
    }

    #[test]
    fn progress_counts_fills_signed_by_the_target_side() {
        use kunlun_client::{Amount, Ccy, TargetSource};
        let row = |side: Option<Side>, amount: i64, bought: &str, sold: &str| TargetSnapshot {
            market: Market::CnA,
            symbol: "600519".into(),
            ccy: Ccy::CNY,
            trading_day: 20261106,
            side,
            amount: Amount::from_units(amount),
            rev: 1,
            set_us: 0,
            set_session_id: 0,
            source: TargetSource::Client,
            prev_side: None,
            prev_amount: Amount::ZERO,
            legs_day: 20261106,
            day_buy_qty: 0,
            day_buy_amt: bought.parse().unwrap(),
            day_sell_qty: 0,
            day_sell_amt: sold.parse().unwrap(),
            note: String::new(),
        };
        let done = |t: &TargetSnapshot| progress_bp(t).map(percent);
        for (side, amount, bought, sold, want) in [
            (Side::Buy, 3_000_000, "1705000", "342400", "45.42%"),
            (Side::Buy, 1_000_000, "0", "513000", "-51.30%"),
            (Side::Sell, 500_000, "0", "513600", "102.72%"),
            (Side::Sell, 500_000, "171000", "0", "-34.20%"),
            (Side::Buy, 1_000_000, "0", "0", "0.00%"),
            (Side::Buy, 3_000_000, "1705", "0", "0.06%"),
            // Half a basis point and more rounds away from zero.
            (Side::Buy, 2_000_000, "99", "0", "0.00%"),
            (Side::Buy, 2_000_000, "100", "0", "0.01%"),
            (Side::Sell, 2_000_000, "100", "0", "-0.01%"),
            (Side::Sell, 2_000_000, "99", "0", "0.00%"),
        ] {
            assert_eq!(
                done(&row(Some(side), amount, bought, sold)).as_deref(),
                Some(want),
                "{side:?} {amount} {bought} {sold}"
            );
        }
        assert_eq!(done(&row(None, 0, "1705000", "0")), None, "no target, no progress");
    }

    #[test]
    fn market_data_renders_as_one_line_each() {
        use kunlun_client::{MarketItem, RejectedItem};
        let r = SubscribeResponse {
            request_id: 4,
            status: 0,
            active: vec![
                MarketItem::new(Market::CnA, "000001"),
                MarketItem::new(Market::CnA, "600519"),
            ],
            rejected: vec![RejectedItem {
                item: MarketItem::new(Market::CnA, "300750"),
                reason: MarketRejectReason::ConnectionLimit.as_u8(),
            }],
        };
        let line = render(&Event::SubscribeResult(r), None).unwrap();
        assert_eq!(line.kind, Some(EventKind::MdResult));
        assert_eq!(
            line.text,
            "<< MD RESULT request_id=4 status=0 active=000001,600519 rejected=300750(connection_limit)"
        );
        let r = SubscribeResponse {
            request_id: 5,
            status: 4004,
            active: vec![],
            rejected: vec![],
        };
        assert_eq!(
            render(&Event::SubscribeResult(r), None).unwrap().text,
            "<< MD RESULT request_id=5 status=4004(unsupported_message) active=- rejected=-"
        );
        let p = |m| Price::new(m, 2).unwrap();
        let d = MarketData {
            market: Market::CnA,
            symbol: "600519".into(),
            trading_day: 20261102,
            period_s: 300,
            bar_end_us: 7,
            open: p(169_900),
            high: p(170_150),
            low: p(169_600),
            close: p(169_720),
            volume: 300,
            is_final: false,
            prev_close: Some(p(169_000)),
            fresh_until_us: 9,
            state: MarketState::Break.as_u8(),
        };
        let line = render(&Event::MarketData(d), None).unwrap();
        assert_eq!(line.kind, Some(EventKind::Md));
        assert_eq!(
            line.text,
            "<< MD cna 600519 day=20261102 end_us=7 O=1699.00 H=1701.50 L=1696.00 C=1697.20 vol=300 final=0 prev_close=1690.00 fresh_until_us=9 state=break"
        );
        let n = MarketNotice {
            market: None,
            kind: MarketNoticeKind::SourceDegraded.as_u8(),
            state: MarketState::SourceDegraded.as_u8(),
            symbol: String::new(),
            until_us: 0,
            text: "quote unavailable".into(),
        };
        let line = render(&Event::MarketNotice(n), None).unwrap();
        assert_eq!(line.kind, Some(EventKind::MdNotice));
        assert_eq!(line.text, "<< MD NOTICE kind=source_degraded market=- state=source_degraded symbol=- until_us=0 text=\"quote unavailable\"");
    }

    #[test]
    fn bar_pages_render_in_shanghai_time() {
        use kunlun_client::BarItem;
        // 2026-11-02 09:35 Shanghai.
        const END: i64 = 1_793_583_300_000_000;
        let p = |m| Price::new(m, 2).unwrap();
        let page = BarsPage {
            request_id: 7,
            result: 0,
            reject_code: 0,
            bars: vec![BarItem {
                bar_end_us: END,
                open: p(169_900),
                high: p(170_150),
                low: p(169_600),
                close: p(169_720),
                volume: 300,
                is_final: true,
            }],
            next_cursor_us: END,
            has_more: true,
        };
        let line = render(
            &Event::BarsResult {
                request_id: 7,
                result: Ok(page.clone()),
            },
            None,
        )
        .unwrap();
        assert_eq!(line.kind, Some(EventKind::Bars));
        assert_eq!(
            line.text,
            "<< BARS request_id=7 result=ok bars=1 next_cursor=2026-11-02 09:35 has_more=1\n     2026-11-02 09:35 O=1699.00 H=1701.50 L=1696.00 C=1697.20 vol=300 final=1"
        );
        assert!(bars_page(&page, Some(2), true).starts_with("<< BARS page=2 request_id=7 result=ok bars=1 next_cursor=2026-11-02 01:35 has_more=1\n     2026-11-02 01:35 "));
        let refused = BarsPage {
            result: 4,
            reject_code: 4004,
            bars: vec![],
            next_cursor_us: 0,
            has_more: false,
            ..page
        };
        assert_eq!(bars_page(&refused, Some(1), false), "<< BARS page=1 request_id=7 result=unavailable reject=4004(unsupported_message) bars=0 next_cursor=- has_more=0");
        assert_eq!(bars_result(1), "unknown_symbol");
        assert_eq!(bars_result(9), "9");
        let failed = render(
            &Event::BarsResult {
                request_id: 8,
                result: Err(ClientError::Closed),
            },
            None,
        )
        .unwrap();
        assert_eq!(
            failed,
            Line {
                kind: None,
                text: "!! bars request_id=8 failed: connection is closed".into()
            }
        );
    }

    #[test]
    fn lifecycle_events_are_notes() {
        let ev = Event::Disconnected {
            reason: DisconnectReason::ServerClosed,
        };
        assert_eq!(
            render(&ev, None),
            Some(Line {
                kind: None,
                text: "!! connection closed".into()
            })
        );
        assert_eq!(
            render(
                &Event::Disconnected {
                    reason: DisconnectReason::ClientClosed
                },
                None
            ),
            None
        );
        assert_eq!(render(&Event::Closed { error: None }, None), None);
        let ev = Event::Reconnecting {
            attempt: 2,
            delay: Duration::from_millis(1500),
            last_error: Some(ClientError::Closed),
        };
        assert_eq!(
            render(&ev, None).unwrap().text,
            "== reconnecting attempt=2 delay_ms=1500 last_error=\"connection is closed\""
        );
        let ev = Event::BackfillDone {
            since_reply_seq: 10,
            replayed: 3,
        };
        assert_eq!(render(&ev, None).unwrap().kind, None);
    }

    #[test]
    fn instrument_rows_and_the_reading_print_as_lines() {
        use kunlun_client::{DayStatus, Flags, InstrumentPhase};
        let row = |symbol: &str, name: &str, flags: Flags, limits: Option<(i64, i64)>, list_date: u32| InstrumentItem {
            symbol: symbol.into(),
            exchange: 2,
            board: 3,
            status: 1,
            flags,
            limit_source: if limits.is_some() { 2 } else { 1 },
            limit_pct: if limits.is_some() { 10 } else { 0 },
            name: name.into(),
            prev_close_m: Some(712),
            limit_up_m: limits.map(|l| l.0),
            limit_down_m: limits.map(|l| l.1),
            min_qty: 100,
            qty_step: 100,
            list_date,
            industry: (list_date > 0).then(|| "房地产·房地产开发".to_string()),
        };
        assert_eq!(
            instrument_line(&row("000002", "万  科Ａ", Flags::NONE, Some((783, 641)), 19910129), 2),
            "<< INSTRUMENT 000002 \"万  科Ａ\" board=szse_main status=normal flags=- prev_close=7.12 limit_up=7.83 limit_down=6.41 pct=10 limits=source qty=100/100 listed=19910129 industry=房地产·房地产开发"
        );
        assert_eq!(
            instrument_line(&row("001400", "C江顺", Flags::NEW_LISTING.with(Flags::NO_LIMIT), None, 0), 2),
            "<< INSTRUMENT 001400 \"C江顺\" board=szse_main status=normal flags=new_listing,no_limit prev_close=7.12 limit_up=- limit_down=- pct=- limits=computed qty=100/100 listed=- industry=-"
        );
        let mut set = InstrumentSet::from_items(
            Market::CnA,
            20261112,
            2,
            vec![row("000002", "万  科Ａ", Flags::NONE, Some((783, 641)), 19910129)],
        );
        set.phase = Some(InstrumentPhase::Confirmed);
        set.pages = 1;
        set.latest_day = 20261113;
        set.latest_status = Some(DayStatus::Pending);
        assert_eq!(
            instruments_summary(&set, 1, 20261113),
            "== instruments day=20261112 rev=2 phase=confirmed total=1 rows=1 pages=1 restarts=0 end=complete result=ok latest_day=20261113 latest_status=pending today=20261113 today_status=pending prices_current=0 matched=1"
        );
    }
}
