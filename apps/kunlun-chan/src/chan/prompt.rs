//! The text of a decision round: what the character is told each time she is asked. Every section is
//! a function of the context; [`assemble`] joins them in a fixed order and passes the whole through
//! the filter that takes the account, the gateway and the keys out. Pure.

use std::collections::BTreeSet;

use kunlun_client::{BarItem, OrdStatus, OrdType, Price, Side};
use kunlun_trading_app::model::money::grouped;
use kunlun_trading_app::model::volume_tone::Tone;

use super::clock::{hhmm, phase_of, secs_to_close, secs_to_lunch, Phase};
use super::journal::date_of;
use super::messages::price_text;
use super::schedule::TurnKind;
use super::signals::{Levels, Signal};
use super::trades::Trades;
use super::triggers::{AccountEventKind, Trigger};
use super::view::{AccountView, OrderView, Origin};
use super::watchlist::{AddedBy, Watchlist};
use crate::brain::redact::Redactor;
use crate::character::params::Params;

/// The most symbols the market summary lists.
pub const BRIEFS_MAX: usize = 8;
/// The most bars of a symbol the summary lists.
pub const BARS_SHOWN: usize = 6;
/// The most messages of the recent events.
pub const EVENTS_MAX: usize = 10;
/// The most characters of what the player wrote about themselves.
pub const USER_MD_MAX: usize = 600;
/// The most characters of a whole prompt before the market summary is cut.
pub const TOTAL_MAX: usize = 12_000;
/// Minutes of orders and fills of the shown symbols that the prompt tells.
pub const ACTIVITY_MINUTES: u64 = 30;
/// Fatigue from which she is told to trade less.
pub const TIRED_FROM: f32 = 70.0;

/// The summary of one symbol's market.
#[derive(Debug, Clone, Default)]
pub struct SymbolBrief {
    /// The symbol
    pub symbol: String,
    /// Its short name
    pub name: Option<String>,
    /// The latest price
    pub last: Option<Price>,
    /// The close of the day before
    pub prev_close: Option<Price>,
    /// The latest bars, the newest last
    pub bars: Vec<BarItem>,
    /// The volume tone of those bars
    pub tones: Vec<Option<Tone>>,
    /// The last completed segment
    pub l1: Option<Levels>,
    /// The segment still forming
    pub l0: Option<Levels>,
    /// The rules that hold on the last completed bar
    pub signals: Vec<Signal>,
}

/// What a prompt is made of.
#[derive(Debug, Clone, Copy)]
pub struct PromptCtx<'a> {
    /// What kind of round
    pub kind: TurnKind,
    /// The time
    pub now_us: u64,
    /// What asked for the round
    pub reasons: &'a [Trigger],
    /// The account
    pub view: &'a AccountView,
    /// The watch list
    pub watch: &'a Watchlist,
    /// Her decisions and lots
    pub trades: &'a Trades,
    /// The market summaries of the symbols that may be listed
    pub briefs: &'a [SymbolBrief],
    /// Her parameters
    pub params: &'a Params,
    /// What the player wrote about themselves
    pub user_md: &'a str,
    /// The latest events in the message feed, oldest first
    pub recent: &'a [String],
    /// What she wrote on the day before, for the pre-open round
    pub yesterday: &'a str,
    /// The day's settlement, for the review round; empty before it is made
    pub settlement: &'a str,
    /// What is drawn on the charts of the symbols she looks at ([`super::drawing_prompt`]); empty
    /// when there is nothing to tell
    pub drawings: &'a str,
}

fn change_pct(last: Option<Price>, prev: Option<Price>) -> Option<f64> {
    let (l, p) = (last?, prev?);
    let scale = l.scale.max(p.scale);
    let up = |x: Price| x.mantissa as f64 * 10f64.powi(i32::from(scale - x.scale));
    (up(p) > 0.0).then(|| (up(l) - up(p)) / up(p) * 100.0)
}

/// `+1.2%` for a gain, `-0.8%` for a loss.
pub fn fmt_pct(pct: f64) -> String {
    format!("{pct:+.1}%")
}

/// `1,523.10`.
pub fn fmt_price(p: Price) -> String {
    price_text(p)
}

fn origin_word(o: Origin) -> &'static str {
    match o {
        Origin::Chan => "昆仑酱",
        Origin::Player => "你",
        Origin::Other => "其他终端",
    }
}

fn side_word(s: Side) -> &'static str {
    match s {
        Side::Buy => "买",
        Side::Sell => "卖",
    }
}

fn dash(p: Option<Price>) -> String {
    p.map_or_else(|| "—".to_string(), fmt_price)
}

/// `1,523.10` of a level of the profile, or a dash.
fn level(p: Option<Price>) -> String {
    dash(p)
}

/// The kind of round and what asked for it, in one line.
fn reason_text(t: &Trigger) -> String {
    match t {
        Trigger::NewSignal { symbol, rule } => format!("{symbol} 出现 {} {}", rule.name(), rule.title()),
        Trigger::Gap { symbol } => format!("{symbol} 跳空开盘"),
        Trigger::VolumeBreakout { symbol } => format!("{symbol} 放量突破"),
        Trigger::AccountEvent { kind, symbol } => {
            let what = match kind {
                AccountEventKind::Fill => "有成交".to_string(),
                AccountEventKind::Done => "有委托结束".to_string(),
                AccountEventKind::Rejected => "有委托被拒".to_string(),
                AccountEventKind::CancelSent => "有撤单送出".to_string(),
                AccountEventKind::Appeared(o) => format!("有{}的新委托", origin_word(*o)),
            };
            format!("{symbol} {what}")
        }
    }
}

fn kind_reason(kind: TurnKind) -> Option<&'static str> {
    match kind {
        TurnKind::PreOpen => Some("09:20 盘前"),
        TurnKind::OpenCheck => Some("09:35 开盘检查"),
        TurnKind::PreClose => Some("14:50 收盘前检查"),
        TurnKind::Review => Some("15:05 盘后复盘"),
        TurnKind::Routine => Some("例行检查（距上一回合约 30 分钟）"),
        TurnKind::Event => None,
    }
}

fn clock_text(minutes: u64) -> String {
    format!("{}:{:02}", minutes / 60, minutes % 60)
}

fn section_scene(c: &PromptCtx<'_>) -> String {
    format!("【场景】{}", c.kind.scene())
}

fn section_time(c: &PromptCtx<'_>) -> String {
    let date = date_of(c.view.day).map_or_else(String::new, |d| d.format("%Y-%m-%d").to_string());
    let phase = match phase_of(c.now_us) {
        Phase::Before0915 => "未开盘".to_string(),
        Phase::PreOpen => "集合竞价".to_string(),
        Phase::Morning => secs_to_lunch(c.now_us).map_or("上午盘".to_string(), |s| {
            format!("上午盘，距午休 {}", clock_text(s / 60))
        }),
        Phase::Lunch => "午休".to_string(),
        Phase::Afternoon => secs_to_close(c.now_us).map_or("下午盘".to_string(), |s| {
            format!("下午盘，距收盘 {}", clock_text(s / 60))
        }),
        Phase::After => "已收盘".to_string(),
    };
    format!("【当前时间】{date} {}（{phase}）", hhmm(c.now_us))
}

fn section_reasons(c: &PromptCtx<'_>) -> String {
    let mut parts: Vec<String> = kind_reason(c.kind).into_iter().map(str::to_string).collect();
    parts.extend(c.reasons.iter().map(reason_text));
    if parts.is_empty() {
        parts.push("有新的变化".to_string());
    }
    format!("【触发原因】{}", parts.join("；"))
}

fn section_watch(c: &PromptCtx<'_>) -> String {
    let mut items: Vec<String> = c
        .watch
        .items()
        .iter()
        .map(|i| {
            let who = match i.by {
                AddedBy::Player => "玩家加".to_string(),
                AddedBy::Chan => match &i.reason {
                    Some(r) => format!("你加：{r}"),
                    None => "你加".to_string(),
                },
            };
            format!("{}（{who}）", i.symbol)
        })
        .collect();
    for h in &c.view.holdings {
        if !c.watch.contains(&h.symbol) {
            items.push(format!("{}（因持仓关注）", h.symbol));
        }
    }
    if items.is_empty() {
        items.push("空".to_string());
    }
    format!("【观察清单】{}", items.join("、"))
}

/// The symbols of the market summary: those the round was asked about, the holdings, those with a
/// rule that holds, in that order, at most [`BRIEFS_MAX`].
fn picked<'a>(c: &'a PromptCtx<'_>) -> Vec<&'a SymbolBrief> {
    let asked: BTreeSet<&str> = c.reasons.iter().map(Trigger::symbol).collect();
    let mut out: Vec<(u8, &SymbolBrief)> = c
        .briefs
        .iter()
        .filter_map(|b| {
            let rank = if asked.contains(b.symbol.as_str()) {
                0
            } else if c.view.holding(&b.symbol).is_some() {
                1
            } else if !b.signals.is_empty() {
                2
            } else {
                return None;
            };
            Some((rank, b))
        })
        .collect();
    out.sort_by_key(|(rank, _)| *rank);
    out.into_iter().map(|(_, b)| b).collect()
}

fn tone_word(t: Option<Tone>) -> &'static str {
    match t {
        Some(Tone::Heavy) => "放量",
        Some(Tone::Light) => "缩量",
        _ => "一般",
    }
}

fn section_briefs(c: &PromptCtx<'_>, limit: usize) -> String {
    let picks: Vec<&SymbolBrief> = picked(c).into_iter().take(limit.min(BRIEFS_MAX)).collect();
    let mut out = String::from("【行情摘要】");
    if picks.is_empty() {
        out.push_str("（没有需要列出的商品）");
    }
    for b in &picks {
        let name = b.name.as_deref().unwrap_or("");
        let pct = change_pct(b.last, b.prev_close).map_or(String::new(), |p| format!(" 今日 {}", fmt_pct(p)));
        out.push_str(&format!("\n  {} {name} 现价 {}{pct}", b.symbol, dash(b.last)));
        if !b.bars.is_empty() {
            let from = b.bars.len().saturating_sub(BARS_SHOWN);
            let bars: Vec<String> = b.bars[from..]
                .iter()
                .map(|x| {
                    format!(
                        "{}/{}/{}/{}/{}",
                        fmt_price(x.open),
                        fmt_price(x.high),
                        fmt_price(x.low),
                        fmt_price(x.close),
                        x.volume
                    )
                })
                .collect();
            out.push_str(&format!(
                "\n         最近{}根 O/H/L/C/量：{}",
                bars.len(),
                bars.join("｜")
            ));
        }
        if b.l1.is_some() || b.l0.is_some() {
            let l1 = b.l1.map_or("P₁ — H₁ — L₁ —".to_string(), |l| {
                format!(
                    "P₁ {} H₁ {} L₁ {}",
                    level(Some(l.poc)),
                    level(Some(l.vah)),
                    level(Some(l.val))
                )
            });
            let l0 = b.l0.map_or("P₀ — H₀ — L₀ —".to_string(), |l| {
                format!(
                    "P₀ {} H₀ {} L₀ {}",
                    level(Some(l.poc)),
                    level(Some(l.vah)),
                    level(Some(l.val))
                )
            });
            let tones: Vec<&str> = b.tones.iter().rev().take(3).rev().map(|t| tone_word(*t)).collect();
            out.push_str(&format!(
                "\n         {l1}｜{l0}｜最近{}根量能：{}",
                tones.len(),
                tones.join("/")
            ));
        }
    }
    if picked(c).len() > limit.min(BRIEFS_MAX) {
        out.push_str("\n  （其余省略）");
    }
    out
}

fn section_signals(c: &PromptCtx<'_>) -> String {
    let lines: Vec<String> = picked(c)
        .iter()
        .take(BRIEFS_MAX)
        .flat_map(|b| b.signals.iter().map(|s| s.text.clone()))
        .collect();
    if lines.is_empty() {
        return "【候选讯号】无".to_string();
    }
    format!("【候选讯号】{}", lines.join("\n  "))
}

fn status_word(o: &OrderView) -> String {
    match o.status {
        OrdStatus::Filled => "已成交".to_string(),
        OrdStatus::PartiallyFilled => format!("部分成交 {}", o.cum_qty),
        OrdStatus::Canceled => "已撤销".to_string(),
        OrdStatus::Rejected => format!("被拒：{}", o.reject.as_deref().unwrap_or("原因不明")),
        OrdStatus::Expired => "已过期".to_string(),
        OrdStatus::DoneForDay => "当日结束".to_string(),
        OrdStatus::PendingCancel => "撤单中".to_string(),
        _ => "未成交".to_string(),
    }
}

fn order_price(o: &OrderView) -> String {
    match (o.ord_type, o.price) {
        (Some(OrdType::Limit), Some(p)) => format!("@{}", fmt_price(p)),
        _ => "@市价".to_string(),
    }
}

fn section_account(c: &PromptCtx<'_>) -> String {
    let v = c.view;
    let money = |a: Option<kunlun_client::Amount>| a.map_or_else(|| "—".to_string(), grouped);
    let mut out = format!(
        "【账户】净值 {}，可用现金 {}，今日盈亏 {}",
        money(v.equity),
        money(v.cash),
        money(v.day_pnl)
    );
    if v.holdings.is_empty() {
        out.push_str("\n  持仓（仅A股）：无");
    } else {
        out.push_str("\n  持仓（仅A股）：");
        for h in &v.holdings {
            let hers = c.trades.lots_remaining(&h.symbol);
            let who = match u64::try_from(h.qty) {
                Ok(q) if hers >= q && q > 0 => "昆仑酱",
                Ok(_) if hers > 0 => "你与昆仑酱",
                _ => "你",
            };
            let float = h.unrealized.map_or(String::new(), |a| {
                format!(" 浮{} {}", if a.0 < 0 { "亏" } else { "盈" }, grouped(a))
            });
            out.push_str(&format!(
                "\n    {} {} {}股（今日可卖 {}）成本 {} 现价 {}{float}｜来源：{who}",
                h.symbol,
                h.name.as_deref().unwrap_or(""),
                h.qty,
                h.sellable_today,
                dash(h.avg_cost),
                dash(h.last),
            ));
        }
    }
    let open: Vec<&OrderView> = v.orders.iter().filter(|o| o.is_open()).collect();
    if open.is_empty() {
        out.push_str("\n  挂单与队列单：无");
    } else {
        out.push_str("\n  挂单与队列单：");
        for o in open {
            let queue = if o.queued {
                o.release_at_us
                    .map_or(" 队列".to_string(), |t| format!(" 队列（{} 送出）", hhmm(t)))
            } else {
                String::new()
            };
            out.push_str(&format!(
                "\n    #{} {} {} {} {}{queue} 来源：{}",
                o.order_id.map_or("—".to_string(), |i| i.to_string()),
                o.symbol,
                side_word(o.side),
                o.qty,
                order_price(o),
                origin_word(o.origin)
            ));
        }
    }
    if v.has_fx {
        out.push_str("\n  另有外汇持仓（不归你管）");
    }
    if !v.restricted.is_empty() {
        let symbols: Vec<&str> = v.restricted.keys().map(String::as_str).collect();
        out.push_str(&format!(
            "\n  受限商品（当日有目标或任务，你不能动）：{}",
            symbols.join("、")
        ));
    }
    out
}

fn section_activity(c: &PromptCtx<'_>) -> String {
    let shown: BTreeSet<&str> = picked(c).iter().take(BRIEFS_MAX).map(|b| b.symbol.as_str()).collect();
    let recent = ACTIVITY_MINUTES * 60 * 1_000_000;
    let lines: Vec<String> = c
        .view
        .recent_orders(recent)
        .filter(|o| shown.contains(o.symbol.as_str()))
        .map(|o| {
            format!(
                "{} {} {} {}股 {} {}（来源：{}）",
                hhmm(o.updated_us),
                o.symbol,
                side_word(o.side),
                o.qty,
                order_price(o),
                status_word(o),
                origin_word(o.origin)
            )
        })
        .collect();
    if lines.is_empty() {
        return "【近30分钟同标的委托与成交】所有来源（含其他终端）：无".to_string();
    }
    format!(
        "【近30分钟同标的委托与成交】所有来源（含其他终端）\n  {}",
        lines.join("\n  ")
    )
}

/// The share of the equity a position of her confidence may take as a reference, in percent.
pub fn suggested_percent(confidence: f32) -> f32 {
    10.0 * (0.5 + confidence / 100.0)
}

fn section_size(c: &PromptCtx<'_>) -> String {
    let conf = c.params.confidence;
    let pct = suggested_percent(conf);
    let money = c
        .view
        .equity
        .map(|e| kunlun_client::Amount(((e.0 as f64) * f64::from(pct) / 100.0) as i128))
        .map_or(String::new(), |a| format!("（约 {} 元）", grouped(a)));
    format!("【建议仓位】按自信 {:.0}：约 净值 × {pct:.0}%{money}（只是参考）", conf)
}

fn section_state(c: &PromptCtx<'_>) -> String {
    let p = c.params;
    let mut out = format!(
        "【你的状态】信赖 {:.0}、自信 {:.0}、冷静 {:.0}、疲劳 {:.0}；连胜 {}",
        p.trust, p.confidence, p.calm, p.fatigue, p.win_streak
    );
    if p.fatigue >= TIRED_FROM {
        out.push_str("；你很累了，少下单");
    }
    out
}

fn section_user(c: &PromptCtx<'_>) -> String {
    let text: String = c.user_md.trim().chars().take(USER_MD_MAX).collect();
    if text.is_empty() {
        return "【关于玩家】还不了解".to_string();
    }
    format!("【关于玩家】{text}")
}

fn section_recent(c: &PromptCtx<'_>) -> String {
    let from = c.recent.len().saturating_sub(EVENTS_MAX);
    let lines = &c.recent[from..];
    if lines.is_empty() {
        return "【最近事件】无".to_string();
    }
    format!("【最近事件】\n  {}", lines.join("\n  "))
}

fn section_extra(c: &PromptCtx<'_>) -> Option<String> {
    match c.kind {
        TurnKind::PreOpen => {
            let mut s = String::from(
                "【盘前】现在是集合竞价前。请检视昨日复盘与隔夜的队列单，可以挂限价承接单（进队列，09:30 送出）或撤掉队列单；盘前建议用限价。",
            );
            if !c.yesterday.trim().is_empty() {
                s.push_str(&format!("\n  昨日笔记：{}", c.yesterday.trim()));
            }
            Some(s)
        }
        TurnKind::Review => {
            let mut s = String::from("【今日成交与损益（依来源）】");
            for origin in [Origin::Chan, Origin::Player, Origin::Other] {
                let filled: Vec<&OrderView> = c
                    .view
                    .orders
                    .iter()
                    .filter(|o| o.origin == origin && o.cum_qty > 0)
                    .collect();
                let shares: u64 = filled.iter().map(|o| o.cum_qty).sum();
                s.push_str(&format!(
                    "\n  {}：{} 笔委托有成交，共 {shares} 股",
                    origin_word(origin),
                    filled.len()
                ));
            }
            if !c.settlement.trim().is_empty() {
                s.push_str(&format!(
                    "
{}",
                    c.settlement.trim()
                ));
            }
            let day = c.view.day;
            let today: Vec<String> = c
                .trades
                .decisions()
                .iter()
                .filter(|d| super::journal::date_of(day).is_some() && d.id.starts_with(&format!("{day}-")))
                .map(|d| {
                    format!(
                        "{} {} {}{}",
                        hhmm(d.ts_us),
                        d.action,
                        d.symbol.as_deref().unwrap_or(""),
                        d.skipped
                            .as_ref()
                            .map_or(String::new(), |r| format!("（没有执行：{r}）"))
                    )
                })
                .collect();
            s.push_str("\n【今日决策与结果】");
            if today.is_empty() {
                s.push('无');
            } else {
                s.push_str(&format!("\n  {}", today.join("\n  ")));
            }
            s.push_str(
                "\n【复盘要求】条列今天的复盘；用 memory_remember（scope=user）更新你对玩家的认识；调整观察清单；规划隔日委托（盘后下的单会进队列，次日开盘送出）。",
            );
            Some(s)
        }
        _ => None,
    }
}

const REPLY_RULES: &str = "【回复要求】先输出决策区块，再用一句话（≤30字）说给玩家听；动到玩家或其他终端的单与持仓要说明理由；简体中文；不得给他人真实投资建议";

/// The sections of the prompt in their order, with the market summary cut to `limit` symbols.
fn sections(c: &PromptCtx<'_>, limit: usize) -> Vec<String> {
    let mut s = vec![
        section_scene(c),
        section_time(c),
        section_reasons(c),
        section_watch(c),
        section_briefs(c, limit),
        section_signals(c),
    ];
    s.extend((!c.drawings.is_empty()).then(|| c.drawings.to_string()));
    s.extend([
        section_account(c),
        section_activity(c),
        section_size(c),
        section_state(c),
        section_user(c),
        section_recent(c),
    ]);
    s.extend(section_extra(c));
    s.push(REPLY_RULES.to_string());
    s
}

/// The prompt of a round, before the filter. When it is longer than [`TOTAL_MAX`] characters the
/// market summary loses symbols from its end.
pub fn assemble_raw(c: &PromptCtx<'_>) -> String {
    let mut limit = BRIEFS_MAX;
    loop {
        let text = sections(c, limit).join("\n");
        if text.chars().count() <= TOTAL_MAX || limit <= 1 {
            return text;
        }
        limit -= 1;
    }
}

/// The prompt of a round, passed through the filter.
pub fn assemble(c: &PromptCtx<'_>, redactor: &Redactor) -> String {
    let made = redactor.scrub(&assemble_raw(c));
    Redactor::log_hits("decision.prompt", &made.hits);
    made.text
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use kunlun_client::Amount;

    use super::*;
    use crate::chan::clock::slot_time_us;
    use crate::chan::signals::Rule;
    use crate::chan::view::{Holding, Restriction};

    const DAY: u32 = 20_261_209;

    fn px(text: &str) -> Price {
        text.parse().unwrap()
    }

    fn at(h: u8, m: u8) -> u64 {
        slot_time_us(DAY, (h, m)).unwrap()
    }

    fn bar(close: &str, volume: u64) -> BarItem {
        let c = px(close);
        BarItem {
            bar_end_us: 1,
            open: px("1520.00"),
            high: px("1525.00"),
            low: px("1518.00"),
            close: c,
            volume,
            is_final: true,
        }
    }

    fn brief(symbol: &str, with_signal: bool) -> SymbolBrief {
        SymbolBrief {
            symbol: symbol.to_string(),
            name: Some("贵州茅台".to_string()),
            last: Some(px("1523.10")),
            prev_close: Some(px("1505.00")),
            bars: vec![bar("1521.00", 1000), bar("1523.10", 2500)],
            tones: vec![Some(Tone::Normal), Some(Tone::Heavy)],
            l1: Some(Levels {
                poc: px("1515.00"),
                vah: px("1520.00"),
                val: px("1498.00"),
            }),
            l0: Some(Levels {
                poc: px("1518.00"),
                vah: px("1525.00"),
                val: px("1500.00"),
            }),
            signals: if with_signal {
                vec![Signal {
                    rule: Rule::R2,
                    symbol: symbol.to_string(),
                    bar_end_us: 1,
                    entry: px("1523.10"),
                    volume_ratio: Some(1.9),
                    text: "R2 600519：收盘 1,523.10 站上 H₁ 1,520.00，量比 1.9".to_string(),
                }]
            } else {
                Vec::new()
            },
        }
    }

    fn view() -> AccountView {
        AccountView {
            now_us: at(10, 17),
            day: DAY,
            trading_day: true,
            equity: Some(Amount::from_units(1_000_000)),
            cash: Some(Amount::from_units(600_000)),
            day_pnl: Some(Amount::from_units(-1_234)),
            holdings: vec![Holding {
                symbol: "000001".to_string(),
                name: Some("平安银行".to_string()),
                qty: 500,
                q_open: 500,
                sellable_today: 500,
                avg_cost: Some(px("11.52")),
                last: Some(px("11.31")),
                prev_close: None,
                unrealized: Some(Amount::from_units(-105)),
                has_target: false,
            }],
            orders: vec![OrderView {
                order_id: Some(9001),
                client_ref: None,
                symbol: "600519".to_string(),
                side: Side::Buy,
                ord_type: Some(OrdType::Limit),
                price: Some(px("1510.00")),
                qty: 200,
                cum_qty: 0,
                leaves_qty: 200,
                avg_px: None,
                status: OrdStatus::New,
                queued: true,
                release_at_us: Some(at(9, 30)),
                origin: Origin::Chan,
                updated_us: at(10, 10),
                reject: None,
                cancel_sent: false,
            }],
            has_fx: true,
            restricted: BTreeMap::from([("002594".to_string(), Restriction::Target)]),
            ..AccountView::default()
        }
    }

    struct Fixture {
        view: AccountView,
        watch: Watchlist,
        trades: Trades,
        params: Params,
        briefs: Vec<SymbolBrief>,
        recent: Vec<String>,
    }

    impl Fixture {
        fn new() -> Self {
            let mut watch = Watchlist::default();
            watch.add("600519", AddedBy::Player, 1, None).unwrap();
            watch
                .add("300750", AddedBy::Chan, 1, Some("R3 形成中".to_string()))
                .unwrap();
            let mut params = Params::default();
            params.trust = 52.0;
            params.confidence = 61.0;
            params.calm = 40.0;
            params.fatigue = 20.0;
            params.win_streak = 2;
            Fixture {
                view: view(),
                watch,
                trades: Trades::default(),
                params,
                briefs: vec![brief("600519", true), brief("300750", false)],
                recent: vec!["10:12 你 000001 100 股市价买入".to_string()],
            }
        }

        fn ctx<'a>(
            &'a self,
            kind: TurnKind,
            reasons: &'a [Trigger],
            user: &'a str,
            yesterday: &'a str,
        ) -> PromptCtx<'a> {
            PromptCtx {
                kind,
                now_us: at(10, 17),
                reasons,
                view: &self.view,
                watch: &self.watch,
                trades: &self.trades,
                briefs: &self.briefs,
                params: &self.params,
                user_md: user,
                recent: &self.recent,
                yesterday,
                settlement: "",
                drawings: "",
            }
        }
    }

    const GOLDEN_DECISION: &str = "【场景】决策
【当前时间】2026-12-09 10:17（上午盘，距午休 1:13）
【触发原因】600519 出现 R2 价值区突破；000001 跳空开盘
【观察清单】600519（玩家加）、300750（你加：R3 形成中）、000001（因持仓关注）
【行情摘要】
  600519 贵州茅台 现价 1,523.10 今日 +1.2%
         最近2根 O/H/L/C/量：1,520.00/1,525.00/1,518.00/1,521.00/1000｜1,520.00/1,525.00/1,518.00/1,523.10/2500
         P₁ 1,515.00 H₁ 1,520.00 L₁ 1,498.00｜P₀ 1,518.00 H₀ 1,525.00 L₀ 1,500.00｜最近2根量能：一般/放量
【候选讯号】R2 600519：收盘 1,523.10 站上 H₁ 1,520.00，量比 1.9
【账户】净值 1,000,000.00，可用现金 600,000.00，今日盈亏 -1,234.00
  持仓（仅A股）：
    000001 平安银行 500股（今日可卖 500）成本 11.52 现价 11.31 浮亏 -105.00｜来源：你
  挂单与队列单：
    #9001 600519 买 200 @1,510.00 队列（09:30 送出） 来源：昆仑酱
  另有外汇持仓（不归你管）
  受限商品（当日有目标或任务，你不能动）：002594
【近30分钟同标的委托与成交】所有来源（含其他终端）
  10:10 600519 买 200股 @1,510.00 未成交（来源：昆仑酱）
【建议仓位】按自信 61：约 净值 × 11%（约 111,000.00 元）（只是参考）
【你的状态】信赖 52、自信 61、冷静 40、疲劳 20；连胜 2
【关于玩家】喜欢做波段，不喜欢追高
【最近事件】
  10:12 你 000001 100 股市价买入
【回复要求】先输出决策区块，再用一句话（≤30字）说给玩家听；动到玩家或其他终端的单与持仓要说明理由；简体中文；不得给他人真实投资建议";

    #[test]
    fn prompt_golden_decision_round() {
        let f = Fixture::new();
        let reasons = [
            Trigger::NewSignal {
                symbol: "600519".to_string(),
                rule: Rule::R2,
            },
            Trigger::Gap {
                symbol: "000001".to_string(),
            },
        ];
        let text = assemble_raw(&f.ctx(TurnKind::Event, &reasons, "喜欢做波段，不喜欢追高", ""));
        assert_eq!(text, GOLDEN_DECISION);
        // No stop or target is named anywhere: A-shares have none, and she sets none.
        for word in ["止损", "停损", "止盈", "目标价", "stop", "target"] {
            assert!(!text.contains(word), "{word}");
        }
        // The order of the sections is fixed and the language rule is the last one.
        let heads: Vec<&str> = text
            .lines()
            .filter(|l| l.starts_with('【'))
            .map(|l| l.split('】').next().unwrap())
            .collect();
        assert_eq!(heads.first(), Some(&"【场景"));
        assert_eq!(heads.last(), Some(&"【回复要求"));
        assert_eq!(heads.len(), 13);
    }

    #[test]
    fn prompt_golden_pre_open() {
        let mut f = Fixture::new();
        f.view.now_us = at(9, 20);
        let mut c = f.ctx(TurnKind::PreOpen, &[], "", "昨天买了 600519，今天想看承接");
        c.now_us = at(9, 20);
        let text = assemble_raw(&c);
        let head: Vec<&str> = text.lines().take(3).collect();
        assert_eq!(
            head,
            vec![
                "【场景】盘前",
                "【当前时间】2026-12-09 09:20（集合竞价）",
                "【触发原因】09:20 盘前",
            ]
        );
        assert!(
            text.contains("【盘前】现在是集合竞价前。请检视昨日复盘与隔夜的队列单"),
            "{text}"
        );
        assert!(text.contains("\n  昨日笔记：昨天买了 600519，今天想看承接"));
        assert!(text.contains("【关于玩家】还不了解"));
        // The pre-open section sits between the recent events and the reply rules.
        let at_of = |needle: &str| text.find(needle).unwrap();
        assert!(at_of("【最近事件】") < at_of("【盘前】") && at_of("【盘前】") < at_of("【回复要求】"));
    }

    #[test]
    fn prompt_golden_review() {
        let mut f = Fixture::new();
        f.view.orders.push(OrderView {
            order_id: Some(9100),
            client_ref: None,
            symbol: "000001".to_string(),
            side: Side::Buy,
            ord_type: Some(OrdType::Market),
            price: None,
            qty: 100,
            cum_qty: 100,
            leaves_qty: 0,
            avg_px: Some(px("11.40")),
            status: OrdStatus::Filled,
            queued: false,
            release_at_us: None,
            origin: Origin::Player,
            updated_us: at(10, 12),
            reject: None,
            cancel_sent: false,
        });
        let id = f.trades.next_decision_id(DAY);
        f.trades.record_decision(crate::chan::trades::DecisionRecord {
            id,
            ts_us: at(10, 5),
            turn: "event".to_string(),
            action: "buy".to_string(),
            symbol: Some("600519".to_string()),
            qty_req: Some(200),
            qty_sent: Some(200),
            price_req: None,
            price_sent: None,
            rule: None,
            confidence: None,
            client_ref: Some(1),
            skipped: None,
            say: String::new(),
        });
        let mut c = f.ctx(TurnKind::Review, &[], "", "");
        c.now_us = at(15, 5);
        let text = assemble_raw(&c);
        assert!(
            text.starts_with("【场景】盘后复盘\n【当前时间】2026-12-09 15:05（已收盘）\n【触发原因】15:05 盘后复盘"),
            "{text}"
        );
        let tail = "【今日成交与损益（依来源）】
  昆仑酱：0 笔委托有成交，共 0 股
  你：1 笔委托有成交，共 100 股
  其他终端：0 笔委托有成交，共 0 股
【今日决策与结果】
  10:05 buy 600519
【复盘要求】条列今天的复盘；用 memory_remember（scope=user）更新你对玩家的认识；调整观察清单；规划隔日委托（盘后下的单会进队列，次日开盘送出）。
【回复要求】";
        assert!(text.contains(tail), "{text}");
    }

    #[test]
    fn prompt_lists_only_symbols_with_a_signal_a_holding_or_an_event_and_caps_them_at_eight() {
        let mut f = Fixture::new();
        // Twelve symbols, three with a signal; one held; two asked about.
        f.briefs = (0..12)
            .map(|n| brief(&format!("6000{n:02}"), n % 4 == 0))
            .chain([brief("000001", false)])
            .collect();
        let reasons = [
            Trigger::Gap {
                symbol: "600011".to_string(),
            },
            Trigger::VolumeBreakout {
                symbol: "600010".to_string(),
            },
        ];
        let c = f.ctx(TurnKind::Event, &reasons, "", "");
        let picks: Vec<&str> = picked(&c).iter().map(|b| b.symbol.as_str()).collect();
        // Asked first, then the holding, then the signals, and no symbol with none of the three.
        assert_eq!(&picks[..3], &["600010", "600011", "000001"]);
        assert_eq!(picks.len(), 6);
        assert!(!picks.contains(&"600001") && !picks.contains(&"600002"));
        // More candidates than eight are cut, and the cut is said.
        f.briefs = (0..20).map(|n| brief(&format!("6000{n:02}"), true)).collect();
        let c = f.ctx(TurnKind::Event, &[], "", "");
        assert_eq!(picked(&c).len(), 20);
        let text = assemble_raw(&c);
        assert_eq!(text.matches("贵州茅台 现价").count(), BRIEFS_MAX);
        assert!(text.contains("（其余省略）"));
    }

    #[test]
    fn a_prompt_over_the_limit_loses_symbols_from_the_summary() {
        let mut f = Fixture::new();
        f.briefs = (0..8).map(|n| brief(&format!("6000{n:02}"), true)).collect();
        f.recent = vec!["字".repeat(1500); 10];
        let c = f.ctx(TurnKind::Event, &[], "", "");
        let text = assemble_raw(&c);
        assert!(text.matches("贵州茅台 现价").count() < 8);
        assert!(text.contains("（其余省略）"));
        assert!(text.ends_with("不得给他人真实投资建议"));
    }

    #[test]
    fn prompt_gives_the_suggested_size_from_the_confidence() {
        assert_eq!(suggested_percent(0.0), 5.0);
        assert!((suggested_percent(61.0) - 11.1).abs() < 1e-4);
        assert_eq!(suggested_percent(100.0), 15.0);
        let mut f = Fixture::new();
        f.params.confidence = 80.0;
        let text = assemble_raw(&f.ctx(TurnKind::Event, &[], "", ""));
        assert!(
            text.contains("【建议仓位】按自信 80：约 净值 × 13%（约 130,000.00 元）（只是参考）"),
            "{text}"
        );
        f.view.equity = None;
        let text = assemble_raw(&f.ctx(TurnKind::Event, &[], "", ""));
        assert!(text.contains("【建议仓位】按自信 80：约 净值 × 13%（只是参考）"));
        // Fatigue is told to her, and a high one asks for fewer orders.
        assert!(text.contains("疲劳 20；连胜 2\n"));
        f.params.fatigue = 75.0;
        let text = assemble_raw(&f.ctx(TurnKind::Event, &[], "", ""));
        assert!(text.contains("疲劳 75；连胜 2；你很累了，少下单"));
    }

    #[test]
    fn prompt_never_contains_the_account_the_gateway_or_the_key() {
        use crate::brain::redact::SecretSet;
        let mut f = Fixture::new();
        f.recent = vec!["10:12 A0099999901 在 gw.example.invalid:8888 说 sk-test-ABCDEF123456".to_string()];
        let text = "我的账号是 A0099999901，密钥 sk-test-ABCDEF123456";
        let ctx = f.ctx(TurnKind::Event, &[], text, "");
        let redactor = Redactor::build(SecretSet {
            accounts: vec!["A0099999901".to_string()],
            gateway: vec!["gw.example.invalid".to_string()],
            secrets: vec!["sk-test-ABCDEF123456".to_string()],
            ..SecretSet::default()
        });
        let raw = assemble_raw(&ctx);
        assert!(
            raw.contains("A0099999901") && raw.contains("gw.example.invalid") && raw.contains("sk-test-ABCDEF123456")
        );
        let sent = assemble(&ctx, &redactor);
        for needle in ["A0099999901", "gw.example.invalid", "sk-test-ABCDEF123456", "99999901"] {
            assert!(!sent.contains(needle), "{needle} leaked: {sent}");
        }
        // What the market and the account say stays.
        assert!(sent.contains("600519") && sent.contains("1,523.10") && sent.contains("000001"));
    }
}
