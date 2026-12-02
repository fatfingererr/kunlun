//! English and Simplified Chinese descriptions of codes and enum values.
//!
//! Everything on the wire stays English (server texts, error slugs, FIX); localisation
//! happens only here, on the client. Tables are plain `match` expressions: the enum tables
//! are exhaustive, so a new variant fails to compile until it is described, and the
//! reject-code table is keyed by the error catalog slug and checked by a test that walks
//! every client-visible catalog entry. The slug table also describes the manager codes of the
//! tasks (`task_invalid` with its [`TaskInvalidReason`], `task_removed`).
//!
//! ```
//! use kunlun_client::{ Describe, Lang, RejectCode, Side };
//!
//! assert_eq!(RejectCode::LoginFailed.describe(Lang::En), "Login failed: incorrect account or password");
//! assert_eq!(Side::Buy.describe(Lang::ZhCn), "买入");
//! ```

use std::fmt;
use std::str::FromStr;

use kunlun_common::announce::{Category as AnnouncementCategory, Severity as AnnouncementSeverity};
use kunlun_common::data_query::instrument::InstrumentsResult;
use kunlun_common::data_query::BarsResult;
use kunlun_common::error::RejectCode;
use kunlun_common::instrument::{Board, DayStatus, Flags, InstrumentPhase, InstrumentStatus, LimitSource};
use kunlun_common::market::Market;
use kunlun_common::order_types::{ExecType, OrdStatus, OrdType, Side, TimeInForce};
use kunlun_common::position::{ccy_minor_dp, Amount};
use kunlun_common::task::{GoalCmp, GoalKind, TaskField, TaskInvalidReason, TaskStatus};
use kunlun_common::wire::client::{MarketNoticeKind, MarketRejectReason, MarketState, NotificationKind};

use crate::error::ClientError;
use crate::event::{ConnState, DisconnectReason, ExecSource};
use crate::instruments::TodayStatus;
use crate::queue::{
    QueueRefusal, QueueStatus, QueuedInfo, EXPIRY_NOT_RELEASED_IN_WINDOW, EXPIRY_NO_RELEASE_WINDOW, EXPIRY_OPERATOR,
};
use crate::risk::{RiskRefusal, RiskRefusalKind};

/// Display language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Lang {
    /// English
    #[default]
    En,
    /// Simplified Chinese (zh-CN)
    ZhCn,
}

impl Lang {
    /// Both languages.
    pub const ALL: [Lang; 2] = [Lang::En, Lang::ZhCn];

    /// BCP 47 tag: `en` or `zh-CN`.
    pub const fn tag(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::ZhCn => "zh-CN",
        }
    }

    /// Parses `en` or `zh-CN` (case-insensitive; `_` accepted for `-`, `zh` alone means
    /// Simplified Chinese).
    pub fn parse(s: &str) -> Option<Lang> {
        match s.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "en" | "en-us" | "en-gb" => Some(Lang::En),
            "zh" | "zh-cn" | "zh-hans" | "zh-hans-cn" => Some(Lang::ZhCn),
            _ => None,
        }
    }

    const fn pick(self, en: &'static str, zh_cn: &'static str) -> &'static str {
        match self {
            Lang::En => en,
            Lang::ZhCn => zh_cn,
        }
    }
}

impl fmt::Display for Lang {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.tag())
    }
}

impl FromStr for Lang {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Lang::parse(s).ok_or_else(|| format!("unknown language: {s:?} (valid values: en, zh-CN)"))
    }
}

/// A short human-readable description in the requested language.
pub trait Describe {
    /// Description in `lang`.
    fn describe(&self, lang: Lang) -> &'static str;
}

/// Descriptions of the error catalog slugs that clients can receive, `(English, zh-CN)`.
fn slug_table(slug: &str) -> Option<(&'static str, &'static str)> {
    Some(match slug {
        // Transport
        "connection_failed" => ("Connection failed", "连接失败"),
        // Identity and authorisation
        "client_not_whitelisted" => ("Client is not on the allow list", "客户端不在允许列表中"),
        "ip_blacklisted" => ("IP address is blocked", "IP 地址已被封禁"),
        "request_expired" => ("Request has expired", "请求已过期"),
        "login_failed" => (
            "Login failed: incorrect account or password",
            "登录失败：账户或密码错误",
        ),
        "account_disabled" => ("Account is disabled", "账户已停用"),
        "market_not_permitted" => (
            "Account is not permitted to trade this market",
            "账户没有该市场的交易权限",
        ),
        "dma_not_permitted" => (
            "Source address or user is not on the DMA allow list",
            "来源地址或用户不在 DMA 允许列表中",
        ),
        "login_timestamp_skew" => ("Login timestamp is outside the allowed skew", "登录时间戳超出允许偏差"),
        "not_logged_in" => ("Not logged in", "尚未登录"),
        "session_account_mismatch" => (
            "Order account does not match the logged-in account",
            "委托账户与登录账户不一致",
        ),
        // Signatures
        "invalid_signature" => ("Invalid signature", "签名无效"),
        // Protocol
        "binary_parsing_error" => ("Binary data could not be parsed", "二进制数据解析错误"),
        "protocol_parsing_error" => ("Protocol parsing error", "协议解析错误"),
        "invalid_frame_length" => ("Invalid frame length", "帧长度错误"),
        "unsupported_message" => ("Unsupported message type", "不支持的消息类型"),
        "invalid_field" => ("Invalid field format or value", "字段格式或取值不合法"),
        // Orders and risk
        "invalid_account" => ("Invalid account format", "账户格式不合法"),
        "unknown_market" => ("The market of the order cannot be determined", "无法确定委托所属市场"),
        "unknown_symbol" => ("Unknown symbol", "交易代码未知"),
        "invalid_quantity" => ("Invalid quantity", "数量不合法"),
        "invalid_price" => ("Invalid price", "价格不合法"),
        "order_not_found" => ("Original order not found", "找不到原委托"),
        "duplicate_client_order_id" => ("Duplicate client order ID", "客户委托编号重复"),
        "replace_not_supported" => ("This market does not support order replacement", "该市场不支持改单"),
        "market_halted" => ("The market has stopped accepting orders", "该市场已暂停接受委托"),
        "risk_rejected" => ("Rejected by risk control", "风控拒绝"),
        "replace_field_conflict" => (
            "A replace must change either the price or the quantity",
            "改单只能修改价格或数量其中之一",
        ),
        "order_already_closed" => (
            "The order is closed and can no longer be cancelled or replaced",
            "委托已结束，不能再删单或改单",
        ),
        "risk_day_limit" => ("Above the day's trading limit", "超过当日交易额度"),
        "risk_above_upper" => ("Above the upper inventory level", "超过库存上限"),
        "risk_below_lower" => ("Below the lower inventory level", "低于库存下限"),
        "risk_not_sellable" => ("Not enough sellable quantity", "可卖数量不足"),
        "risk_market_order" => ("Risk control does not take this market order", "风控不支持此市价单"),
        // Targets
        "target_conflict" => (
            "The target was changed by another connection; reload it",
            "目标已被其他连接修改，请重新加载",
        ),
        "target_rejected" => (
            "The target is not allowed (market, amount or number of targets)",
            "目标不被允许（市场、金额或目标数量超出限制）",
        ),
        // Service capacity
        "service_not_ready" => ("Service is not ready yet", "服务尚未就绪"),
        "rate_limited" => ("Order rate limit exceeded", "下单速率超过限制"),
        "too_many_connections" => ("Too many connections", "连接数超过限制"),
        "downstream_unavailable" => ("Downstream service is unavailable", "下游服务不可用"),
        "forward_dropped" => ("The order was dropped while being forwarded", "委托在转发途中被丢弃"),
        // Time
        "timestamp_expired" => ("Timestamp is outside the allowed skew", "时间戳超出允许偏差"),
        "timeout" => ("Operation timed out", "操作超时"),
        // System
        "internal_error" => ("Internal server error", "服务器内部错误"),
        // Tasks (manager requests)
        "task_invalid" => (
            "The task request does not fit: deadline, accounts, market, lots, overlap or number of tasks",
            "任务请求不符合条件：期限、账户、市场、整手、重叠或任务数量",
        ),
        "task_removed" => (
            "The task was removed and can no longer be changed",
            "任务已撤销，不能再修改",
        ),
        _ => {
            return None;
        }
    })
}

const UNKNOWN_CODE: (&str, &str) = ("Unknown error code", "未知错误码");

/// Description of an error catalog slug; `None` for slugs that never reach clients (the task
/// codes `task_invalid` and `task_removed` of the manager protocol are described too).
pub fn describe_slug(slug: &str, lang: Lang) -> Option<&'static str> {
    slug_table(slug).map(|(en, zh)| lang.pick(en, zh))
}

/// Description of a reject code as received on the wire (`Reject.code`,
/// `OrderStatus.reject_code`, `LoginResponse.reject_code`); unknown codes get a generic text.
pub fn describe_reject_code(code: u16, lang: Lang) -> &'static str {
    RejectCode::from_u16(code)
        .and_then(|c| describe_slug(c.slug(), lang))
        .unwrap_or_else(|| lang.pick(UNKNOWN_CODE.0, UNKNOWN_CODE.1))
}

/// Description of a notification kind as received on the wire (`Notification.kind`).
pub fn describe_notification_kind(kind: u16, lang: Lang) -> &'static str {
    match NotificationKind::from_u16(kind) {
        Some(k) => k.describe(lang),
        None => lang.pick("Notification", "通知"),
    }
}

/// Description of a market state as received on the wire (`MarketData.state`,
/// `MarketNotice.state`); 0 and unknown codes get a generic text.
pub fn describe_market_state(code: u8, lang: Lang) -> &'static str {
    match MarketState::from_u8(code) {
        Some(s) => s.describe(lang),
        None => lang.pick("Unknown", "未知"),
    }
}

/// Description of a market-data notice kind as received on the wire (`MarketNotice.kind`).
pub fn describe_market_notice_kind(kind: u8, lang: Lang) -> &'static str {
    match MarketNoticeKind::from_u8(kind) {
        Some(k) => k.describe(lang),
        None => lang.pick("Market-data notice", "行情通知"),
    }
}

/// Description of why a market-data item was refused (`RejectedItem.reason`).
pub fn describe_market_reject_reason(reason: u8, lang: Lang) -> &'static str {
    match MarketRejectReason::from_u8(reason) {
        Some(r) => r.describe(lang),
        None => lang.pick("Refused", "被拒绝"),
    }
}

/// Description of a bar page's result as received on the wire (`BarsResponse.result`).
pub fn describe_bars_result(code: u8, lang: Lang) -> &'static str {
    match BarsResult::from_u8(code) {
        Some(r) => r.describe(lang),
        None => lang.pick("No bars", "无K线"),
    }
}

/// Description of an instrument page's result as received on the wire
/// (`InstrumentsResponse.result`).
pub fn describe_instruments_result(code: u8, lang: Lang) -> &'static str {
    match InstrumentsResult::from_u8(code) {
        Some(r) => r.describe(lang),
        None => lang.pick("No instrument master", "无商品档"),
    }
}

/// Why an instrument page (or a whole reading) has no rows: the server does not provide the
/// instrument master (reject 4004), another reject code, or the page's result.
pub fn describe_instruments_outcome(result: u8, reject_code: u16, lang: Lang) -> &'static str {
    if reject_code == RejectCode::UnsupportedMessage.as_u16() {
        lang.pick(
            "The server does not provide the instrument master",
            "服务器未提供商品档",
        )
    } else if reject_code != 0 {
        describe_reject_code(reject_code, lang)
    } else {
        describe_instruments_result(result, lang)
    }
}

/// The short labels of the flags of an instrument, in flag order: `ST` or `*ST`, `退市整理`,
/// `新股`, `除息`, `除权`, `未盈利`, `同股不同权`, `无涨跌幅限制` (zh-CN). A share with the
/// delisting risk shows `*ST` alone; unknown bits show nothing.
pub fn instrument_flag_labels(flags: Flags, lang: Lang) -> Vec<&'static str> {
    let table: [(Flags, &'static str, &'static str); 9] = [
        (Flags::RISK_WARNING, "ST", "ST"),
        (Flags::DELISTING_RISK, "*ST", "*ST"),
        (Flags::DELISTING_PERIOD, "Delisting period", "退市整理"),
        (Flags::NEW_LISTING, "New listing", "新股"),
        (Flags::EX_DIVIDEND, "Ex-dividend", "除息"),
        (Flags::EX_RIGHTS, "Ex-rights", "除权"),
        (Flags::UNPROFITABLE, "Unprofitable", "未盈利"),
        (Flags::WEIGHTED_VOTING, "Weighted voting rights", "同股不同权"),
        (Flags::NO_LIMIT, "No price limit", "无涨跌幅限制"),
    ];
    table
        .iter()
        .filter(|(f, _, _)| flags.contains(*f))
        .filter(|(f, _, _)| !(*f == Flags::RISK_WARNING && flags.contains(Flags::DELISTING_RISK)))
        .map(|(_, en, zh)| lang.pick(en, zh))
        .collect()
}

/// What a queued status says, with when the order is sent (`M/D HH:MM` in the market's local
/// time): `中台收单，11/5 09:29 送出`, or after an amendment `中台委托已改单，11/5 09:29 送出`.
pub fn describe_queued(info: &QueuedInfo, lang: Lang) -> String {
    let time = info.short_time();
    match (lang, info.replaced) {
        (Lang::En, false) => format!("Queued; to be sent at {time}"),
        (Lang::En, true) => format!("Queued order amended; to be sent at {time}"),
        (Lang::ZhCn, false) => format!("中台收单，{time} 送出"),
        (Lang::ZhCn, true) => format!("中台委托已改单，{time} 送出"),
    }
}

/// Description of why a queued order expired ([`QueueStatus::ExpiredInQueue`]); unknown reasons
/// get a generic text.
pub fn describe_expiry_reason(reason: &str, lang: Lang) -> &'static str {
    match reason {
        EXPIRY_NOT_RELEASED_IN_WINDOW => lang.pick("Not sent within its trading session", "未能在交易时段内送出"),
        EXPIRY_NO_RELEASE_WINDOW => lang.pick("No trading session to send it in", "找不到可送出的交易时段"),
        EXPIRY_OPERATOR => lang.pick("Set to expired by the operator", "由管理员设为失效"),
        _ => lang.pick("Expired", "已失效"),
    }
}

impl Describe for QueueStatus {
    /// What happened to the queued order, without the time ([`describe_queued`] adds it).
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            QueueStatus::Queued(q) if q.replaced => lang.pick("Queued order amended", "中台委托已改单"),
            QueueStatus::Queued(_) => lang.pick("Queued", "中台收单"),
            QueueStatus::CanceledInQueue => lang.pick("Canceled in the queue", "已在中台撤单"),
            QueueStatus::ExpiredInQueue { .. } => lang.pick("Queued order expired", "中台委托已失效"),
            QueueStatus::ReleaseRejected { .. } => lang.pick("Not sent at the open", "开盘送出失败"),
        }
    }
}

impl Describe for QueueRefusal {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            QueueRefusal::NotQueueable => lang.pick(
                "Outside trading hours only day limit orders are accepted",
                "非交易时段只接受当日有效的限价委托",
            ),
            QueueRefusal::BeyondHorizon => lang.pick(
                "The next trading session is too far away",
                "距下一个交易时段过久，不接受委托",
            ),
            QueueRefusal::QueueFull => lang.pick("Too many orders are waiting to be sent", "待送出的委托已达上限"),
            QueueRefusal::BeingReleased => {
                lang.pick("The order is being sent; try again shortly", "委托正在送出，请稍后再试")
            }
        }
    }
}

impl Describe for RiskRefusalKind {
    /// The condition alone; [`RiskRefusal::describe`] adds the figures of the refusal.
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            RiskRefusalKind::NotReady | RiskRefusalKind::EngineError => {
                lang.pick("Risk control is unavailable right now", "风控服务暂不可用")
            }
            k => describe_reject_code(k.code(), lang),
        }
    }
}

/// `digits` (an optional `-`, digits, and an optional fraction) with a comma between every three
/// digits of the integer part: `-1234567.5` becomes `-1,234,567.5`.
fn group_thousands(digits: &str) -> String {
    let (sign, unsigned) = match digits.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", digits),
    };
    let (int, frac) = match unsigned.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (unsigned, None),
    };
    let mut out = String::with_capacity(digits.len() + int.len() / 3);
    out.push_str(sign);
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if let Some(f) = frac {
        out.push('.');
        out.push_str(f);
    }
    out
}

impl RiskRefusal {
    /// The refusal as one sentence in `lang`: the condition, what it concerns in parentheses (the
    /// currency, the symbol, the market and side), then its figures. Quantities and amounts carry
    /// thousands separators, amounts the decimal places of their currency, quantities of A-shares
    /// the unit `股` (`shares`); a figure the text did not carry is left out.
    ///
    /// ```
    /// use kunlun_client::{ Lang, RiskRefusal };
    ///
    /// let r = RiskRefusal::parse(5016, "risk: above_upper market=cna symbol=600519 qty=2300 working=300 order=800 upper=3000").unwrap();
    /// assert_eq!(r.describe(Lang::ZhCn), "超过库存上限（600519）：上限 3,000 股，目前 2,300 股，在途买入 300 股，本单 800 股");
    /// assert_eq!(r.describe(Lang::En), "Above the upper inventory level (600519): upper 3,000 shares, now 2,300 shares, working buys 300 shares, this order 800 shares");
    /// ```
    pub fn describe(&self, lang: Lang) -> String {
        let zh = lang == Lang::ZhCn;
        let unit = match (self.market, zh) {
            (Some(Market::CnA), true) => " 股",
            (Some(Market::CnA), false) => " shares",
            _ => "",
        };
        let qty = |v: i64| format!("{}{unit}", group_thousands(&v.to_string()));
        let dp = self.ccy.map_or(0, ccy_minor_dp);
        let money = |v: Amount| group_thousands(&v.format_dp(dp));
        let mut figures: Vec<String> = Vec::new();
        let mut push = |label: (&'static str, &'static str), value: Option<String>| {
            if let Some(v) = value {
                figures.push(format!("{} {v}", lang.pick(label.0, label.1)));
            }
        };
        let subject = match self.kind {
            RiskRefusalKind::DayLimit => {
                push(("limit", "额度"), self.limit.map(money));
                push(("used", "已用"), self.used.map(money));
                push(("this order", "本单"), self.order_amount.map(money));
                self.ccy.map(|c| c.to_string())
            }
            RiskRefusalKind::AboveUpper => {
                push(("upper", "上限"), self.upper.map(qty));
                push(("now", "目前"), self.qty.map(qty));
                push(("working buys", "在途买入"), self.working.map(qty));
                push(("this order", "本单"), self.order_qty.map(qty));
                self.symbol.clone()
            }
            RiskRefusalKind::BelowLower => {
                push(("lower", "下限"), self.lower.map(qty));
                push(("now", "目前"), self.qty.map(qty));
                push(("working sells", "在途卖出"), self.working.map(qty));
                push(("this order", "本单"), self.order_qty.map(qty));
                self.symbol.clone()
            }
            RiskRefusalKind::NotSellable => {
                push(("sellable", "可卖"), self.sellable.map(qty));
                push(("this order", "本单"), self.order_qty.map(qty));
                self.symbol.clone()
            }
            RiskRefusalKind::MarketOrder => {
                let words: Vec<&str> = [
                    self.market.map(|m| m.describe(lang)),
                    self.side.map(|s| s.describe(lang)),
                ]
                .into_iter()
                .flatten()
                .collect();
                (!words.is_empty()).then(|| words.join(" "))
            }
            RiskRefusalKind::NotReady if self.is_baseline_pending() => {
                Some(lang.pick("waiting for the day's baseline", "待换日同步").to_string())
            }
            RiskRefusalKind::NotReady | RiskRefusalKind::EngineError => {
                self.market.map(|m| m.describe(lang).to_string())
            }
        };
        let mut out = self.kind.describe(lang).to_string();
        if let Some(s) = subject {
            out.push_str(&if zh { format!("（{s}）") } else { format!(" ({s})") });
        }
        if !figures.is_empty() {
            out.push_str(if zh { "：" } else { ": " });
            out.push_str(&figures.join(if zh { "，" } else { ", " }));
        }
        out
    }
}

impl Describe for BarsResult {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            BarsResult::Ok => lang.pick("OK", "成功"),
            BarsResult::UnknownSymbol => lang.pick("No bars exist for this symbol", "该代码没有K线"),
            BarsResult::UnsupportedPeriod => lang.pick("This bar period does not exist", "不支持该K线周期"),
            BarsResult::InvalidRange => lang.pick("Invalid time range", "时间范围不正确"),
            BarsResult::Unavailable => lang.pick("Bars are unavailable right now", "K线暂不可用"),
            BarsResult::RateLimited => lang.pick("Too many bar requests", "K线请求过于频繁"),
        }
    }
}

impl Describe for InstrumentsResult {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            InstrumentsResult::Ok => lang.pick("OK", "成功"),
            InstrumentsResult::Unavailable => {
                lang.pick("The instrument master is unavailable right now", "商品档暂不可用")
            }
            InstrumentsResult::NotFound => lang.pick("No instrument master is ready yet", "商品档尚未就绪"),
            InstrumentsResult::Changed => lang.pick(
                "The instrument master was updated; read it again",
                "商品档已更新，请重新读取",
            ),
            InstrumentsResult::Invalid => lang.pick("Invalid instrument master request", "商品档请求不正确"),
            InstrumentsResult::RateLimited => lang.pick("Too many instrument master requests", "商品档请求过于频繁"),
        }
    }
}

impl Describe for DayStatus {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            DayStatus::Pending => lang.pick("Being updated", "更新中"),
            DayStatus::Ready => lang.pick("Ready", "已就绪"),
            DayStatus::Failed => lang.pick("Update failed", "更新失败"),
            DayStatus::NonTrading => lang.pick("Not a trading day", "非交易日"),
        }
    }
}

impl Describe for InstrumentPhase {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            InstrumentPhase::Preopen => lang.pick("Pre-open version", "盘前版"),
            InstrumentPhase::Confirmed => lang.pick("Confirmed version", "确认版"),
            InstrumentPhase::Manual => lang.pick("Manual update", "手动更新"),
        }
    }
}

impl Describe for TodayStatus {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            TodayStatus::Ready => lang.pick("Updated today", "今日已更新"),
            TodayStatus::NotStarted | TodayStatus::Pending => lang.pick("Not updated today yet", "今日未更新"),
            TodayStatus::Failed => lang.pick("Today's update failed", "今日更新失败"),
            TodayStatus::NonTrading => lang.pick("Not a trading day", "非交易日"),
            TodayStatus::Unknown => lang.pick("Unknown", "未知"),
        }
    }
}

impl Describe for Board {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            Board::SseMain => lang.pick("SSE main board", "上证主板"),
            Board::Star => lang.pick("STAR Market", "科创板"),
            Board::SzseMain => lang.pick("SZSE main board", "深证主板"),
            Board::Chinext => lang.pick("ChiNext", "创业板"),
            Board::Bse => lang.pick("Beijing Stock Exchange", "北交所"),
        }
    }
}

impl Describe for InstrumentStatus {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            InstrumentStatus::Normal => lang.pick("Trading", "正常交易"),
            InstrumentStatus::Suspended => lang.pick("Suspended", "停牌"),
            InstrumentStatus::Pending => lang.pick("Not listed yet", "待上市"),
        }
    }
}

impl Describe for LimitSource {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            LimitSource::Computed => lang.pick("Computed before the open", "盘前计算"),
            LimitSource::Source => lang.pick("Exchange values", "交易所数据"),
        }
    }
}

impl Describe for MarketState {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            MarketState::Open => lang.pick("Trading", "交易中"),
            MarketState::Break => lang.pick("Midday break", "午间休市"),
            MarketState::Closed => lang.pick("Closed", "已收盘"),
            MarketState::NonTrading => lang.pick("Not a trading day", "非交易日"),
            MarketState::SourceDegraded => lang.pick("Data source failing", "行情源异常"),
        }
    }
}

impl Describe for MarketNoticeKind {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            MarketNoticeKind::MarketState => lang.pick("Market state changed", "市场状态变化"),
            MarketNoticeKind::SourceDegraded => lang.pick("Market data unavailable", "行情暂不可用"),
            MarketNoticeKind::SourceRecovered => lang.pick("Market data available again", "行情已恢复"),
            MarketNoticeKind::SymbolUnknown => lang.pick("Unknown symbol", "代码未知"),
            MarketNoticeKind::ServiceShutdown => lang.pick("Market-data service is stopping", "行情服务即将停止"),
            MarketNoticeKind::InstrumentsUpdated => lang.pick("Instrument master updated", "商品档已更新"),
        }
    }
}

impl Describe for MarketRejectReason {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            MarketRejectReason::UnknownSymbol => lang.pick("Unknown symbol", "代码未知"),
            MarketRejectReason::ConnectionLimit => {
                lang.pick("Too many symbols on this connection", "本连接订阅数量已达上限")
            }
            MarketRejectReason::MarketNotSupported => lang.pick("No market data for this market", "该市场不提供行情"),
            MarketRejectReason::NotSubscribed => lang.pick("Not subscribed", "尚未订阅"),
        }
    }
}

impl Describe for RejectCode {
    fn describe(&self, lang: Lang) -> &'static str {
        describe_reject_code(self.as_u16(), lang)
    }
}

impl Describe for Side {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            Side::Buy => lang.pick("Buy", "买入"),
            Side::Sell => lang.pick("Sell", "卖出"),
        }
    }
}

impl Describe for OrdType {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            OrdType::Market => lang.pick("Market", "市价"),
            OrdType::Limit => lang.pick("Limit", "限价"),
        }
    }
}

impl Describe for TimeInForce {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            TimeInForce::Day => lang.pick("Day", "当日有效"),
            TimeInForce::Ioc => lang.pick("Immediate or cancel", "立即成交剩余撤销"),
            TimeInForce::Fok => lang.pick("Fill or kill", "全部成交否则撤销"),
        }
    }
}

impl Describe for OrdStatus {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            OrdStatus::New => lang.pick("New", "已报"),
            OrdStatus::PartiallyFilled => lang.pick("Partially filled", "部分成交"),
            OrdStatus::Filled => lang.pick("Filled", "全部成交"),
            OrdStatus::DoneForDay => lang.pick("Done for day", "当日已结束"),
            OrdStatus::Canceled => lang.pick("Canceled", "已删单"),
            OrdStatus::PendingCancel => lang.pick("Pending cancel", "删单中…"),
            OrdStatus::Rejected => lang.pick("Rejected", "委托失败"),
            OrdStatus::PendingNew => lang.pick("Pending new", "委托中…"),
            OrdStatus::Expired => lang.pick("Expired", "已过期"),
            OrdStatus::PendingReplace => lang.pick("Pending replace", "改单中…"),
        }
    }
}

impl Describe for ExecType {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            ExecType::New => lang.pick("New", "委托确认"),
            ExecType::DoneForDay => lang.pick("Done for day", "当日结束"),
            ExecType::Canceled => lang.pick("Canceled", "删单成功"),
            ExecType::Replaced => lang.pick("Replaced", "改单成功"),
            ExecType::PendingCancel => lang.pick("Pending cancel", "删单中…"),
            ExecType::Rejected => lang.pick("Rejected", "拒绝"),
            ExecType::PendingNew => lang.pick("Pending new", "委托中…"),
            ExecType::Expired => lang.pick("Expired", "已过期"),
            ExecType::Restated => lang.pick("Restated", "重述"),
            ExecType::PendingReplace => lang.pick("Pending replace", "改单中…"),
            ExecType::Trade => lang.pick("Trade", "成交"),
            ExecType::TradeCancel => lang.pick("Trade cancel", "成交取消"),
        }
    }
}

impl Describe for Market {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            Market::Fx => lang.pick("FX", "外汇"),
            Market::CnA => lang.pick("China A-shares", "A股"),
        }
    }
}

impl Describe for NotificationKind {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            NotificationKind::Info => lang.pick("Information", "一般消息"),
            NotificationKind::MarketHalted => lang.pick("Market halted", "市场暂停接受委托"),
            NotificationKind::MarketResumed => lang.pick("Market resumed", "市场恢复接受委托"),
            NotificationKind::ForceLogout => lang.pick("Logged out by the server", "服务器要求登出"),
            NotificationKind::ServiceShutdown => lang.pick("Service is shutting down", "服务即将关闭"),
            NotificationKind::RiskChanged => lang.pick("Risk plan changed", "风控计划已更新"),
            NotificationKind::TaskChanged => lang.pick("Tasks changed", "任务已更新"),
            NotificationKind::Announcement => lang.pick("Announcement", "系统公告"),
        }
    }
}

impl Describe for AnnouncementCategory {
    fn describe(&self, lang: Lang) -> &'static str {
        lang.pick(self.en(), self.zh_cn())
    }
}

impl Describe for AnnouncementSeverity {
    fn describe(&self, lang: Lang) -> &'static str {
        lang.pick(self.en(), self.zh_cn())
    }
}

impl Describe for TaskStatus {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            TaskStatus::InProgress => lang.pick("In progress", "进行中"),
            TaskStatus::Achieved => lang.pick("Achieved", "达成"),
            TaskStatus::Missed => lang.pick("Missed", "未达成"),
        }
    }
}

impl Describe for GoalCmp {
    /// The sign of the direction, the same in every language: `≥` (at least), `≤` (at most).
    fn describe(&self, _lang: Lang) -> &'static str {
        self.symbol()
    }
}

impl Describe for GoalKind {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            GoalKind::Qty => lang.pick("Quantity", "数量"),
            GoalKind::Value => lang.pick("Market value", "市值"),
            GoalKind::AvgCost => lang.pick("Average cost", "均价"),
        }
    }
}

impl Describe for TaskField {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            TaskField::Market => lang.pick("Market", "市场"),
            TaskField::Symbol => lang.pick("Symbol", "代码"),
            TaskField::SymbolName => lang.pick("Name", "名称"),
            TaskField::Goals => lang.pick("Goals", "目标"),
            TaskField::Deadline => lang.pick("Deadline", "期限"),
            TaskField::Note => lang.pick("Note", "说明"),
            TaskField::Accounts => lang.pick("Accounts", "账户"),
        }
    }
}

impl Describe for TaskInvalidReason {
    /// Why a task write was refused with `task_invalid` (the error's `reason`).
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            TaskInvalidReason::DeadlinePast => lang.pick("The deadline is before today", "期限早于今天"),
            TaskInvalidReason::AccountNotInFund => {
                lang.pick("An account does not belong to the fund", "账户不属于该基金")
            }
            TaskInvalidReason::AccountNotActive => {
                lang.pick("An account does not exist or is not active", "账户不存在或未启用")
            }
            TaskInvalidReason::MarketNotAllowed => lang.pick(
                "The market takes no tasks, or an account may not trade it",
                "该市场不能建立任务，或账户不能交易该市场",
            ),
            TaskInvalidReason::QtyLot => lang.pick(
                "An A-share quantity goal must be a whole number of lots of 100 shares",
                "A股数量目标须为 100 股的整数倍",
            ),
            TaskInvalidReason::Overlap => lang.pick(
                "An account already has an unfinished task in this symbol",
                "账户在该代码已有未结束的任务",
            ),
            TaskInvalidReason::TooMany => {
                lang.pick("The fund has as many open tasks as allowed", "基金未结束的任务已达上限")
            }
            TaskInvalidReason::NoGoal => lang.pick("A task needs at least one goal", "任务至少需要一个目标"),
            TaskInvalidReason::FundClosed => lang.pick("The fund is closed", "基金已关闭"),
        }
    }
}

/// Description of the `reason` of a `task_invalid` error as received (`deadline_past`, …);
/// a reason this version does not know gets the description of the code.
pub fn describe_task_invalid_reason(reason: &str, lang: Lang) -> &'static str {
    match TaskInvalidReason::parse(reason) {
        Some(r) => r.describe(lang),
        None => describe_slug("task_invalid", lang).unwrap_or_else(|| lang.pick(UNKNOWN_CODE.0, UNKNOWN_CODE.1)),
    }
}

impl Describe for ConnState {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            ConnState::Connecting => lang.pick("Connecting", "正在连接"),
            ConnState::LoggedIn => lang.pick("Logged in", "已登录"),
            ConnState::Reconnecting => lang.pick("Reconnecting", "正在重新连接"),
            ConnState::Closed => lang.pick("Closed", "连接已关闭"),
        }
    }
}

impl Describe for DisconnectReason {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            DisconnectReason::ServerClosed => lang.pick("The server closed the connection", "服务器关闭了连接"),
            DisconnectReason::HeartbeatTimeout => lang.pick("Heartbeat timed out", "心跳超时"),
            DisconnectReason::ServiceShutdown => lang.pick("The service shut down", "服务已关闭"),
            DisconnectReason::Protocol(_) => lang.pick("Protocol error", "协议错误"),
            DisconnectReason::Io(_) => lang.pick("Network error", "网络错误"),
            DisconnectReason::ClientClosed => lang.pick("Disconnected by the client", "客户端主动断开"),
        }
    }
}

impl Describe for ExecSource {
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            ExecSource::Live => lang.pick("Live", "实时"),
            ExecSource::Backfill => lang.pick("Backfill", "补漏"),
        }
    }
}

impl Describe for ClientError {
    /// Describes the kind of error; a login rejection is described by its reject code.
    fn describe(&self, lang: Lang) -> &'static str {
        match self {
            ClientError::Io(_) => lang.pick("Network error", "网络错误"),
            ClientError::Tls(_) => lang.pick(
                "TLS handshake failed: the server certificate could not be verified",
                "TLS 握手失败：无法验证服务器证书",
            ),
            ClientError::Wire(_) => lang.pick("Invalid message", "消息格式错误"),
            ClientError::LoginRejected { code, .. } => describe_reject_code(*code, lang),
            ClientError::Timeout(_) => lang.pick("Request timed out", "请求超时"),
            ClientError::Closed => lang.pick("Not connected", "连接已关闭"),
            ClientError::Config(_) => lang.pick("Invalid configuration", "配置无效"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::error_catalog::{ErrorAudience, ERROR_CATALOG};
    use kunlun_common::wire::WireError;

    /// Characters that exist only in Traditional Chinese; none may appear in zh-CN texts.
    const TRADITIONAL_ONLY: &str =
        "單號帳戶連線錯誤證務請訊態價買賣場過時間開關權據處檔應發體負餘額並說認啟協議變類數設網絡雙確頁複礙";

    /// Words no zh-CN text uses, separated by spaces: Taiwanese usage whose mainland word the
    /// texts use instead (设置, 导出, 文件, 连接, 加载, 备用, 消息, 列, 返回, 点击), 部位 (a position
    /// is 持仓), and 钱包 and 分行 (the bank is 银行, the fund 基金). The trading App and the
    /// manager App check their texts against the same list.
    const AVOIDED_WORDS: &str = "设定 汇出 档案 连线 载入 备援 讯息 栏位 回传 点选 部位 钱包 分行";

    #[test]
    fn chinese_texts_avoid_the_listed_words() {
        // Every text of the tables, also those no enum walk reaches: the source before the tests.
        let source = include_str!("i18n.rs");
        let tables = &source[..source.find("#[cfg(test)]\nmod tests").expect("the test module")];
        let texts = all_zh_cn_texts();
        for word in AVOIDED_WORDS.split(' ') {
            assert!(!tables.contains(word), "{word:?} in the tables of i18n.rs");
            for text in &texts {
                assert!(!text.contains(word), "{word:?} in {text:?}");
            }
        }
    }

    fn all_zh_cn_texts() -> Vec<&'static str> {
        let z = Lang::ZhCn;
        let mut v: Vec<&'static str> = ERROR_CATALOG.iter().filter_map(|e| describe_slug(e.slug, z)).collect();
        v.extend([Side::Buy, Side::Sell].iter().map(|x| x.describe(z)));
        v.extend([OrdType::Market, OrdType::Limit].iter().map(|x| x.describe(z)));
        v.extend(
            [TimeInForce::Day, TimeInForce::Ioc, TimeInForce::Fok]
                .iter()
                .map(|x| x.describe(z)),
        );
        v.extend(
            [
                OrdStatus::New,
                OrdStatus::PartiallyFilled,
                OrdStatus::Filled,
                OrdStatus::DoneForDay,
                OrdStatus::Canceled,
                OrdStatus::PendingCancel,
                OrdStatus::Rejected,
                OrdStatus::PendingNew,
                OrdStatus::Expired,
                OrdStatus::PendingReplace,
            ]
            .iter()
            .map(|x| x.describe(z)),
        );
        v.extend(
            [
                ExecType::New,
                ExecType::DoneForDay,
                ExecType::Canceled,
                ExecType::Replaced,
                ExecType::PendingCancel,
                ExecType::Rejected,
                ExecType::PendingNew,
                ExecType::Expired,
                ExecType::Restated,
                ExecType::PendingReplace,
                ExecType::Trade,
                ExecType::TradeCancel,
            ]
            .iter()
            .map(|x| x.describe(z)),
        );
        v.extend(Market::ALL.iter().map(|x| x.describe(z)));
        v.extend((0..=8).map(|k| describe_notification_kind(k, z)));
        v.extend(AnnouncementCategory::ALL.iter().map(|x| x.describe(z)));
        v.extend(AnnouncementSeverity::ALL.iter().map(|x| x.describe(z)));
        v.extend((0..=6).map(|k| describe_market_state(k, z)));
        v.extend((0..=6).map(|k| describe_market_notice_kind(k, z)));
        v.extend((0..=5).map(|k| describe_market_reject_reason(k, z)));
        v.extend((0..=7).map(|k| describe_bars_result(k, z)));
        v.extend(
            [
                ConnState::Connecting,
                ConnState::LoggedIn,
                ConnState::Reconnecting,
                ConnState::Closed,
            ]
            .iter()
            .map(|x| x.describe(z)),
        );
        v.extend(
            [
                DisconnectReason::ServerClosed,
                DisconnectReason::HeartbeatTimeout,
                DisconnectReason::ServiceShutdown,
                DisconnectReason::Protocol(String::new()),
                DisconnectReason::Io(String::new()),
                DisconnectReason::ClientClosed,
            ]
            .iter()
            .map(|x| x.describe(z)),
        );
        v.extend([ExecSource::Live, ExecSource::Backfill].iter().map(|x| x.describe(z)));
        v.extend(
            [
                ClientError::io(std::io::ErrorKind::Other, "x"),
                ClientError::Tls(String::new()),
                ClientError::Wire(WireError::UnknownType(0)),
                ClientError::LoginRejected {
                    code: 2200,
                    text: String::new(),
                },
                ClientError::Timeout("x"),
                ClientError::Closed,
                ClientError::Config(String::new()),
            ]
            .iter()
            .map(|x| x.describe(z)),
        );
        v.push(describe_reject_code(4242, z));
        v.extend(queue_statuses().iter().map(|x| x.describe(z)));
        v.extend(QueueRefusal::ALL.iter().map(|x| x.describe(z)));
        v.extend(
            ["not_released_in_window", "no_release_window", "operator", "x"].map(|r| describe_expiry_reason(r, z)),
        );
        v.extend(RiskRefusalKind::ALL.iter().map(|x| x.describe(z)));
        v.extend(TaskStatus::ALL.iter().map(|x| x.describe(z)));
        v.extend(GoalKind::ALL.iter().map(|x| x.describe(z)));
        v.extend(TaskField::ALL.iter().map(|x| x.describe(z)));
        v.extend(TaskInvalidReason::ALL.iter().map(|x| x.describe(z)));
        v.extend((0..=6).map(|k| describe_instruments_result(k, z)));
        v.push(describe_instruments_outcome(0, 4004, z));
        v.extend(DayStatus::ALL.iter().map(|x| x.describe(z)));
        v.extend(InstrumentPhase::ALL.iter().map(|x| x.describe(z)));
        v.extend(Board::ALL.iter().map(|x| x.describe(z)));
        v.extend(InstrumentStatus::ALL.iter().map(|x| x.describe(z)));
        v.extend(LimitSource::ALL.iter().map(|x| x.describe(z)));
        v.extend(
            [
                TodayStatus::Ready,
                TodayStatus::NotStarted,
                TodayStatus::Pending,
                TodayStatus::Failed,
                TodayStatus::NonTrading,
                TodayStatus::Unknown,
            ]
            .iter()
            .map(|x| x.describe(z)),
        );
        v.extend(instrument_flag_labels(Flags(u16::MAX), z));
        v
    }

    #[test]
    fn instrument_texts_describe_results_flags_and_today() {
        assert_eq!(describe_instruments_result(2, Lang::ZhCn), "商品档尚未就绪");
        assert_eq!(
            describe_instruments_result(3, Lang::En),
            "The instrument master was updated; read it again"
        );
        assert_eq!(describe_instruments_result(42, Lang::ZhCn), "无商品档");
        assert_eq!(describe_instruments_outcome(1, 4004, Lang::ZhCn), "服务器未提供商品档");
        assert_eq!(describe_instruments_outcome(1, 2205, Lang::ZhCn), "尚未登录");
        assert_eq!(describe_instruments_outcome(1, 0, Lang::ZhCn), "商品档暂不可用");
        for r in InstrumentsResult::ALL {
            for lang in Lang::ALL {
                assert_ne!(
                    r.describe(lang),
                    describe_instruments_result(42, lang),
                    "{r:?} has its own text"
                );
            }
        }
        let st = Flags::RISK_WARNING.with(Flags::DELISTING_RISK);
        assert_eq!(instrument_flag_labels(st, Lang::ZhCn), ["*ST"], "*ST alone");
        assert_eq!(instrument_flag_labels(Flags::RISK_WARNING, Lang::ZhCn), ["ST"]);
        assert_eq!(
            instrument_flag_labels(Flags::NEW_LISTING.with(Flags::NO_LIMIT), Lang::ZhCn),
            ["新股", "无涨跌幅限制"]
        );
        assert_eq!(
            instrument_flag_labels(Flags::EX_DIVIDEND.with(Flags::UNPROFITABLE), Lang::En),
            ["Ex-dividend", "Unprofitable"]
        );
        assert!(instrument_flag_labels(Flags::NONE, Lang::ZhCn).is_empty());
        assert!(
            instrument_flag_labels(Flags(1 << 12), Lang::ZhCn).is_empty(),
            "unknown bits show nothing"
        );
        assert_eq!(
            (Board::SseMain.describe(Lang::ZhCn), Board::Star.describe(Lang::ZhCn)),
            ("上证主板", "科创板")
        );
        assert_eq!(
            (
                InstrumentStatus::Suspended.describe(Lang::ZhCn),
                LimitSource::Computed.describe(Lang::ZhCn)
            ),
            ("停牌", "盘前计算")
        );
        assert_eq!(
            (
                TodayStatus::Pending.describe(Lang::ZhCn),
                TodayStatus::NotStarted.describe(Lang::ZhCn)
            ),
            ("今日未更新", "今日未更新")
        );
        assert_eq!(
            (
                DayStatus::Failed.describe(Lang::ZhCn),
                InstrumentPhase::Confirmed.describe(Lang::ZhCn)
            ),
            ("更新失败", "确认版")
        );
    }

    /// The refusal of `code` with `text`.
    fn refusal(code: u16, text: &str) -> RiskRefusal {
        RiskRefusal::parse(code, text).unwrap_or_else(|| panic!("{code} {text:?} is a risk refusal"))
    }

    #[test]
    fn risk_refusals_read_as_one_sentence() {
        let cases = [
            (
                5015,
                "risk: day_limit ccy=CNY market=cna used=507850.00 limit=600000.00 order=850000.00",
                "超过当日交易额度（CNY）：额度 600,000.00，已用 507,850.00，本单 850,000.00",
                "Above the day's trading limit (CNY): limit 600,000.00, used 507,850.00, this order 850,000.00",
            ),
            (
                5016,
                "risk: above_upper market=cna symbol=600519 qty=2300 working=300 order=800 upper=3000",
                "超过库存上限（600519）：上限 3,000 股，目前 2,300 股，在途买入 300 股，本单 800 股",
                "Above the upper inventory level (600519): upper 3,000 shares, now 2,300 shares, working buys 300 shares, this order 800 shares",
            ),
            (
                5017,
                "risk: below_lower market=fx symbol=GBPUSD qty=0 working=0 order=10000 lower=0",
                "低于库存下限（GBPUSD）：下限 0，目前 0，在途卖出 0，本单 10,000",
                "Below the lower inventory level (GBPUSD): lower 0, now 0, working sells 0, this order 10,000",
            ),
            (
                5018,
                "risk: not_sellable market=cna symbol=600519 sellable=800 order=1200",
                "可卖数量不足（600519）：可卖 800 股，本单 1,200 股",
                "Not enough sellable quantity (600519): sellable 800 shares, this order 1,200 shares",
            ),
            (5019, "risk: market_order market=fx side=buy", "风控不支持此市价单（外汇 买入）", "Risk control does not take this market order (FX Buy)"),
            (6000, "risk engine not ready: baseline pending", "风控服务暂不可用（待换日同步）", "Risk control is unavailable right now (waiting for the day's baseline)"),
            (6000, "release: risk engine not ready: market cna", "风控服务暂不可用（A股）", "Risk control is unavailable right now (China A-shares)"),
            (6000, "risk engine not ready", "风控服务暂不可用", "Risk control is unavailable right now"),
            (6000, "risk engine error: wal write failed", "风控服务暂不可用", "Risk control is unavailable right now"),
        ];
        for (code, text, zh, en) in cases {
            let r = refusal(code, text);
            assert_eq!(r.describe(Lang::ZhCn), zh, "{text}");
            assert_eq!(r.describe(Lang::En), en, "{text}");
            assert!(en.is_ascii());
            for c in zh.chars() {
                assert!(!TRADITIONAL_ONLY.contains(c), "Traditional character {c:?} in {zh:?}");
            }
        }
    }

    #[test]
    fn risk_refusals_leave_out_what_the_text_did_not_carry() {
        // A pool in yen has no decimals; a released refusal reads the same.
        let r = refusal(
            5015,
            "release: risk: day_limit ccy=JPY market=fx used=1234567 limit=2000000 order=900000.5",
        );
        assert_eq!(
            r.describe(Lang::ZhCn),
            "超过当日交易额度（JPY）：额度 2,000,000，已用 1,234,567，本单 900,000.5"
        );
        // Missing figures and a missing symbol.
        assert_eq!(
            refusal(5016, "risk: above_upper market=cna upper=3000").describe(Lang::ZhCn),
            "超过库存上限：上限 3,000 股"
        );
        assert_eq!(
            refusal(5018, "risk: not_sellable symbol=600519").describe(Lang::ZhCn),
            "可卖数量不足（600519）"
        );
        assert_eq!(
            refusal(5019, "risk: market_order market=cna").describe(Lang::ZhCn),
            "风控不支持此市价单（A股）"
        );
        assert_eq!(
            refusal(5019, "").describe(Lang::En),
            "Risk control does not take this market order"
        );
        // A short position and a level below zero, without a unit for FX.
        let r = refusal(
            5017,
            "risk: below_lower market=fx symbol=USDJPY qty=-1250000 working=10000 order=50000 lower=-1300000",
        );
        assert_eq!(
            r.describe(Lang::ZhCn),
            "低于库存下限（USDJPY）：下限 -1,300,000，目前 -1,250,000，在途卖出 10,000，本单 50,000"
        );
        // An amount without its currency keeps its own decimals.
        assert_eq!(
            refusal(5015, "risk: day_limit used=12345.678").describe(Lang::En),
            "Above the day's trading limit: used 12,345.678"
        );
    }

    #[test]
    fn thousands_are_grouped_in_the_integer_part() {
        for (digits, want) in [
            ("0", "0"),
            ("999", "999"),
            ("1000", "1,000"),
            ("-1000", "-1,000"),
            ("123456", "123,456"),
            ("1234567.891", "1,234,567.891"),
            ("-100.00", "-100.00"),
            ("9223372036854775807", "9,223,372,036,854,775,807"),
        ] {
            assert_eq!(group_thousands(digits), want);
        }
    }

    fn queued(replaced: bool) -> QueuedInfo {
        let release_at = chrono::DateTime::parse_from_rfc3339("2026-11-05T09:29:00+08:00").unwrap();
        QueuedInfo {
            release_at,
            day: 20_261_105,
            replaced,
        }
    }

    fn queue_statuses() -> [QueueStatus; 5] {
        [
            QueueStatus::Queued(queued(false)),
            QueueStatus::Queued(queued(true)),
            QueueStatus::CanceledInQueue,
            QueueStatus::ExpiredInQueue { reason: String::new() },
            QueueStatus::ReleaseRejected { reason: String::new() },
        ]
    }

    #[test]
    fn every_client_visible_catalog_entry_is_described_in_both_languages() {
        let mut checked = 0;
        for e in ERROR_CATALOG.iter().filter(|e| e.audience == ErrorAudience::External) {
            for lang in Lang::ALL {
                let text = describe_slug(e.slug, lang)
                    .unwrap_or_else(|| panic!("E{:04} {} has no {} description", e.code, e.slug, lang.tag()));
                assert!(
                    !text.trim().is_empty(),
                    "E{:04} {} has an empty {} description",
                    e.code,
                    e.slug,
                    lang.tag()
                );
            }
            checked += 1;
        }
        assert!(checked >= 22, "only {checked} client-visible codes found");
    }

    #[test]
    fn every_reject_code_has_its_own_description() {
        for code in RejectCode::ALL {
            for lang in Lang::ALL {
                assert_ne!(
                    code.describe(lang),
                    describe_reject_code(4242, lang),
                    "{code:?} falls back to the generic text"
                );
            }
        }
        assert_eq!(describe_reject_code(4242, Lang::En), "Unknown error code");
        assert_eq!(describe_reject_code(2200, Lang::ZhCn), "登录失败：账户或密码错误");
        assert_eq!(
            describe_reject_code(5013, Lang::En),
            "The target was changed by another connection; reload it"
        );
        assert_eq!(
            describe_reject_code(5014, Lang::ZhCn),
            "目标不被允许（市场、金额或目标数量超出限制）"
        );
    }

    #[test]
    fn english_texts_are_ascii_and_chinese_texts_are_simplified() {
        for e in ERROR_CATALOG {
            if let Some(en) = describe_slug(e.slug, Lang::En) {
                assert!(en.is_ascii(), "{en}");
            }
        }
        for text in all_zh_cn_texts() {
            assert!(!text.is_empty());
            for c in text.chars() {
                assert!(!TRADITIONAL_ONLY.contains(c), "Traditional character {c:?} in {text:?}");
            }
        }
    }

    #[test]
    fn languages_parse_and_print() {
        assert_eq!(Lang::parse("zh-CN"), Some(Lang::ZhCn));
        assert_eq!(Lang::parse("zh_cn"), Some(Lang::ZhCn));
        assert_eq!(Lang::parse(" EN "), Some(Lang::En));
        assert_eq!(Lang::parse("fr"), None);
        assert_eq!("zh-CN".parse::<Lang>().unwrap().to_string(), "zh-CN");
        assert_eq!(Lang::default(), Lang::En);
    }

    #[test]
    fn errors_are_described_by_kind() {
        let e = ClientError::LoginRejected {
            code: 2201,
            text: "account disabled".into(),
        };
        assert_eq!(e.describe(Lang::ZhCn), "账户已停用");
        assert_eq!(ClientError::Closed.describe(Lang::En), "Not connected");
        assert_eq!(describe_notification_kind(5, Lang::ZhCn), "服务即将关闭");
        assert_eq!(describe_notification_kind(99, Lang::En), "Notification");
    }

    #[test]
    fn market_data_codes_are_described() {
        assert_eq!(describe_market_state(2, Lang::ZhCn), "午间休市");
        assert_eq!(describe_market_state(0, Lang::En), "Unknown");
        assert_eq!(describe_market_notice_kind(2, Lang::En), "Market data unavailable");
        assert_eq!(describe_market_notice_kind(42, Lang::ZhCn), "行情通知");
        assert_eq!(describe_market_reject_reason(2, Lang::ZhCn), "本连接订阅数量已达上限");
        for code in 1..=5u8 {
            assert_ne!(describe_market_state(code, Lang::En), "Unknown");
            assert_ne!(describe_market_notice_kind(code, Lang::En), "Market-data notice");
        }
        for code in 1..=4u8 {
            assert!(describe_market_reject_reason(code, Lang::En).is_ascii());
            assert_ne!(describe_market_reject_reason(code, Lang::En), "Refused");
        }
    }

    #[test]
    fn queue_statuses_and_refusals_are_described() {
        assert_eq!(describe_queued(&queued(false), Lang::ZhCn), "中台收单，11/5 09:29 送出");
        assert_eq!(
            describe_queued(&queued(false), Lang::En),
            "Queued; to be sent at 11/5 09:29"
        );
        assert_eq!(
            describe_queued(&queued(true), Lang::ZhCn),
            "中台委托已改单，11/5 09:29 送出"
        );
        assert_eq!(
            QueueStatus::ReleaseRejected { reason: String::new() }.describe(Lang::ZhCn),
            "开盘送出失败"
        );
        assert_eq!(QueueStatus::CanceledInQueue.describe(Lang::ZhCn), "已在中台撤单");
        assert_eq!(
            QueueStatus::ExpiredInQueue { reason: String::new() }.describe(Lang::ZhCn),
            "中台委托已失效"
        );
        assert_eq!(
            describe_expiry_reason("not_released_in_window", Lang::En),
            "Not sent within its trading session"
        );
        assert_eq!(describe_expiry_reason("something else", Lang::ZhCn), "已失效");
        assert_eq!(
            QueueRefusal::BeingReleased.describe(Lang::ZhCn),
            "委托正在送出，请稍后再试"
        );
        for lang in Lang::ALL {
            let mut texts: Vec<&str> = queue_statuses().iter().map(|x| x.describe(lang)).collect();
            texts.extend(QueueRefusal::ALL.iter().map(|x| x.describe(lang)));
            for t in &texts {
                assert!(!t.trim().is_empty());
                assert_eq!(lang == Lang::En, t.is_ascii(), "{t}");
            }
        }
    }

    #[test]
    fn tasks_are_described() {
        assert_eq!(describe_notification_kind(7, Lang::ZhCn), "任务已更新");
        assert_eq!(describe_notification_kind(7, Lang::En), "Tasks changed");
        assert_eq!(
            describe_slug("task_invalid", Lang::ZhCn),
            Some("任务请求不符合条件：期限、账户、市场、整手、重叠或任务数量")
        );
        assert_eq!(
            describe_slug("task_removed", Lang::ZhCn),
            Some("任务已撤销，不能再修改")
        );
        assert_eq!(
            describe_slug("task_removed", Lang::En),
            Some("The task was removed and can no longer be changed")
        );
        assert_eq!(TaskStatus::InProgress.describe(Lang::ZhCn), "进行中");
        assert_eq!(TaskStatus::Achieved.describe(Lang::ZhCn), "达成");
        assert_eq!(TaskStatus::Missed.describe(Lang::ZhCn), "未达成");
        assert_eq!(
            (GoalCmp::Gte.describe(Lang::ZhCn), GoalCmp::Lte.describe(Lang::En)),
            ("≥", "≤")
        );
        assert_eq!(GoalKind::ALL.map(|k| k.describe(Lang::ZhCn)), ["数量", "市值", "均价"]);
        assert_eq!(TaskField::Deadline.describe(Lang::ZhCn), "期限");
        assert_eq!(
            describe_task_invalid_reason("qty_lot", Lang::ZhCn),
            "A股数量目标须为 100 股的整数倍"
        );
        assert_eq!(
            describe_task_invalid_reason("something_new", Lang::ZhCn),
            describe_slug("task_invalid", Lang::ZhCn).unwrap()
        );
        // The manager codes are described by slug; they are not reject codes of the trading
        // connection.
        for (code, slug) in [(4106, "task_invalid"), (5104, "task_removed")] {
            assert_eq!(RejectCode::from_u16(code), None);
            let e = ERROR_CATALOG.iter().find(|e| e.code == u32::from(code)).unwrap();
            assert_eq!(e.slug, slug);
        }
        for lang in Lang::ALL {
            let mut texts: Vec<&str> = TaskStatus::ALL.iter().map(|x| x.describe(lang)).collect();
            texts.extend(GoalKind::ALL.iter().map(|x| x.describe(lang)));
            texts.extend(TaskField::ALL.iter().map(|x| x.describe(lang)));
            texts.extend(TaskInvalidReason::ALL.iter().map(|x| x.describe(lang)));
            texts.extend(["task_invalid", "task_removed"].map(|s| describe_slug(s, lang).unwrap()));
            for t in &texts {
                assert!(!t.trim().is_empty());
                assert_eq!(lang == Lang::En, t.is_ascii(), "{t}");
            }
        }
    }

    #[test]
    fn bar_results_are_described() {
        assert_eq!(describe_bars_result(4, Lang::ZhCn), "K线暂不可用");
        assert_eq!(describe_bars_result(1, Lang::En), "No bars exist for this symbol");
        assert_eq!(describe_bars_result(42, Lang::En), "No bars");
        for r in BarsResult::ALL {
            for lang in Lang::ALL {
                assert_ne!(
                    r.describe(lang),
                    describe_bars_result(42, lang),
                    "{r:?} has its own text"
                );
            }
            assert!(r.describe(Lang::En).is_ascii());
        }
    }
}
