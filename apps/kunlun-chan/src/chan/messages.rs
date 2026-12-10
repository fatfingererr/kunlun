//! The message feed: what the account's orders and the system tell, each by who says it. The text
//! of an order's event is made here from the event alone, so that it can be checked without a
//! window.

use std::collections::VecDeque;

use kunlun_client::{OrdStatus, OrdType, Price, Side};
use kunlun_trading_app::model::input::cna_price;
use kunlun_trading_app::model::timefmt::time_of_day;

use super::events::OrderEvent;
use super::view::{OrderView, Origin};
use crate::i18n::ZH;

/// Messages the feed keeps; the oldest go first.
pub const CAPACITY: usize = 2000;

/// Who says a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speaker {
    /// A system announcement
    Announcement,
    /// The market
    Market,
    /// The character
    Chan,
    /// The player
    Player,
    /// Another terminal of the account
    Other,
    /// A fill
    Fill,
    /// The system: queued orders, rejections, the connection
    System,
}

impl Speaker {
    /// Every speaker, in the order the filter lists them.
    pub const ALL: [Speaker; 7] = [
        Speaker::Announcement,
        Speaker::Market,
        Speaker::Chan,
        Speaker::Player,
        Speaker::Other,
        Speaker::Fill,
        Speaker::System,
    ];

    /// Place in [`Speaker::ALL`].
    pub fn index(self) -> usize {
        Speaker::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }

    /// The word the filter and the lines use.
    pub fn label(self) -> &'static str {
        match self {
            Speaker::Announcement => ZH.speaker_announcement,
            Speaker::Market => ZH.speaker_market,
            Speaker::Chan => ZH.speaker_chan,
            Speaker::Player => ZH.speaker_player,
            Speaker::Other => ZH.speaker_other,
            Speaker::Fill => ZH.speaker_fill,
            Speaker::System => ZH.speaker_system,
        }
    }
}

/// One line of the feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// When it happened (unix microseconds)
    pub ts_us: u64,
    /// Who says it
    pub speaker: Speaker,
    /// What is said
    pub text: String,
    /// The symbol it is about
    pub symbol: Option<String>,
    /// The order it is about
    pub order_id: Option<u64>,
}

impl Message {
    /// A message of `speaker` at `ts_us`.
    pub fn new(ts_us: u64, speaker: Speaker, text: impl Into<String>) -> Self {
        Message {
            ts_us,
            speaker,
            text: text.into(),
            symbol: None,
            order_id: None,
        }
    }
}

/// Which speakers' messages the feed shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpeakerFilter {
    shown: [bool; 7],
}

impl Default for SpeakerFilter {
    fn default() -> Self {
        SpeakerFilter { shown: [true; 7] }
    }
}

impl SpeakerFilter {
    /// Whether the messages of `speaker` show.
    pub fn shows(&self, speaker: Speaker) -> bool {
        self.shown[speaker.index()]
    }

    /// Shows or hides the messages of `speaker`.
    pub fn set(&mut self, speaker: Speaker, shown: bool) {
        self.shown[speaker.index()] = shown;
    }
}

/// The messages, oldest first.
#[derive(Debug, Clone, Default)]
pub struct MessageLog {
    ring: VecDeque<Message>,
    /// Which speakers show
    pub filter: SpeakerFilter,
}

impl MessageLog {
    /// Adds a message; past [`CAPACITY`] the oldest goes.
    pub fn push(&mut self, m: Message) {
        if self.ring.len() == CAPACITY {
            self.ring.pop_front();
        }
        self.ring.push_back(m);
    }

    /// The messages the filter shows, oldest first.
    pub fn visible(&self) -> impl Iterator<Item = &Message> {
        self.ring.iter().filter(|m| self.filter.shows(m.speaker))
    }

    /// Number of messages kept.
    pub fn len(&self) -> usize {
        self.ring.len()
    }

    /// Whether no message is kept.
    pub fn is_empty(&self) -> bool {
        self.ring.is_empty()
    }

    /// Forgets every message; the filter stays.
    pub fn clear(&mut self) {
        self.ring.clear();
    }
}

/// `1523.10` as `1,523.10`: an A-share price with two decimals and its integer part in groups of
/// three digits; a price of more decimals keeps them.
pub fn price_text(p: Price) -> String {
    let text = cna_price(p).to_string();
    let (int, rest) = text.split_once('.').map_or((text.as_str(), ""), |(i, r)| (i, r));
    let (sign, digits) = int.strip_prefix('-').map_or(("", int), |d| ("-", d));
    let mut grouped = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    if rest.is_empty() {
        format!("{sign}{grouped}")
    } else {
        format!("{sign}{grouped}.{rest}")
    }
}

fn side_word(side: Side) -> &'static str {
    match side {
        Side::Buy => ZH.buy,
        Side::Sell => ZH.sell,
    }
}

fn origin_word(origin: Origin) -> &'static str {
    match origin {
        Origin::Chan => ZH.origin_chan,
        Origin::Player => ZH.origin_player,
        Origin::Other => ZH.origin_other,
    }
}

/// `600519 买入 200 股`: what an order is, for a line about it.
fn order_text(o: &OrderView) -> String {
    format!("{} {} {} {}", o.symbol, side_word(o.side), o.qty, ZH.shares)
}

/// `600519 200 股 限价买入 @1,523.10`: an order as it was sent.
fn sent_text(o: &OrderView) -> String {
    let kind = match o.ord_type {
        Some(OrdType::Market) => ZH.market_order,
        Some(OrdType::Limit) => ZH.limit_order,
        _ => "",
    };
    let price = o
        .price
        .filter(|_| o.ord_type == Some(OrdType::Limit))
        .map(|p| format!(" @{}", price_text(p)))
        .unwrap_or_default();
    format!(
        "{} {} {}{}{}{}",
        o.symbol,
        o.qty,
        ZH.shares,
        kind,
        side_word(o.side),
        price
    )
}

/// The messages an order's event tells; `tz` is the zone the queue's send time is shown in.
pub fn describe(event: &OrderEvent, tz: &str) -> Vec<Message> {
    let line = |o: &OrderView, speaker: Speaker, text: String| Message {
        ts_us: o.updated_us,
        speaker,
        text,
        symbol: Some(o.symbol.clone()),
        order_id: o.order_id,
    };
    match event {
        OrderEvent::Appeared { order: o } => {
            let (speaker, suffix) = match o.origin {
                Origin::Player => (Speaker::Player, String::new()),
                Origin::Other => (Speaker::Other, format!("（{}）", ZH.origin_other)),
                Origin::Chan => (Speaker::Chan, String::new()),
            };
            vec![line(o, speaker, format!("{}{suffix}", sent_text(o)))]
        }
        OrderEvent::Queued { order: o } => {
            let at = o
                .release_at_us
                .map(|us| {
                    format!(
                        "，{}{}{}",
                        ZH.msg_queued_at,
                        &time_of_day(us, tz)[..5],
                        ZH.msg_queued_send
                    )
                })
                .unwrap_or_default();
            vec![line(
                o,
                Speaker::System,
                format!("{}：{}{at}", ZH.msg_queued, order_text(o)),
            )]
        }
        OrderEvent::Released { order: o } => {
            vec![line(
                o,
                Speaker::System,
                format!("{}：{}", ZH.msg_released, order_text(o)),
            )]
        }
        OrderEvent::Fill { order: o, qty, price } => {
            let at = price.map(|p| format!(" @{}", price_text(p))).unwrap_or_default();
            let text = format!(
                "{} {} {} {} {}{at}（{}）",
                ZH.msg_fill,
                o.symbol,
                side_word(o.side),
                qty,
                ZH.shares,
                origin_word(o.origin)
            );
            vec![line(o, Speaker::Fill, text)]
        }
        OrderEvent::Rejected { order: o, reason } => {
            vec![line(
                o,
                Speaker::System,
                format!("{}：{}，{reason}", ZH.msg_rejected, order_text(o)),
            )]
        }
        OrderEvent::CancelSent { order: o } => {
            vec![line(
                o,
                Speaker::System,
                format!("{}：{}", ZH.msg_cancel_sent, order_text(o)),
            )]
        }
        OrderEvent::Done { order: o } => {
            let word = match o.status {
                OrdStatus::Canceled => ZH.msg_cancelled,
                OrdStatus::Expired => ZH.msg_expired,
                OrdStatus::DoneForDay => ZH.msg_done_for_day,
                _ => return Vec::new(),
            };
            vec![line(o, Speaker::System, format!("{word}：{}", order_text(o)))]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(text: &str) -> Price {
        text.parse().unwrap()
    }

    fn order(origin: Origin, status: OrdStatus) -> OrderView {
        OrderView {
            order_id: Some(9001),
            client_ref: None,
            symbol: "600519".into(),
            side: Side::Buy,
            ord_type: Some(OrdType::Limit),
            price: Some(px("1523.1")),
            qty: 200,
            cum_qty: 0,
            leaves_qty: 200,
            avg_px: None,
            status,
            queued: false,
            release_at_us: None,
            origin,
            updated_us: 7,
            reject: None,
            cancel_sent: false,
        }
    }

    #[test]
    fn prices_read_with_two_decimals_and_groups_of_three_digits() {
        assert_eq!(price_text(px("1523.1")), "1,523.10");
        assert_eq!(price_text(px("12")), "12.00");
        assert_eq!(price_text(px("1234567.5")), "1,234,567.50");
        assert_eq!(price_text(px("999.99")), "999.99");
        assert_eq!(price_text(px("10.8342")), "10.8342");
        assert_eq!(price_text(px("-1523.1")), "-1,523.10");
    }

    #[test]
    fn the_log_keeps_the_latest_and_shows_what_the_filter_shows() {
        let mut log = MessageLog::default();
        for i in 0..(CAPACITY as u64 + 5) {
            let speaker = if i % 2 == 0 { Speaker::Fill } else { Speaker::System };
            log.push(Message::new(i, speaker, format!("m{i}")));
        }
        assert_eq!(log.len(), CAPACITY);
        assert_eq!(log.visible().next().map(|m| m.ts_us), Some(5));
        log.filter.set(Speaker::System, false);
        assert!(log.visible().all(|m| m.speaker == Speaker::Fill));
        assert_eq!(log.visible().count(), CAPACITY / 2);
        assert!(log.filter.shows(Speaker::Fill) && !log.filter.shows(Speaker::System));
        log.clear();
        assert!(log.is_empty());
        assert!(!log.filter.shows(Speaker::System), "the filter stays");
        for s in Speaker::ALL {
            assert_eq!(Speaker::ALL[s.index()], s);
            assert!(!s.label().is_empty());
        }
    }

    #[test]
    fn an_order_of_each_origin_is_told_by_its_speaker() {
        let said = |o: OrderView| describe(&OrderEvent::Appeared { order: o }, "Asia/Shanghai");
        let player = said(order(Origin::Player, OrdStatus::New));
        assert_eq!(player.len(), 1);
        assert_eq!(player[0].speaker, Speaker::Player);
        assert_eq!(player[0].text, "600519 200 股限价买入 @1,523.10");
        assert_eq!(
            (player[0].symbol.as_deref(), player[0].order_id, player[0].ts_us),
            (Some("600519"), Some(9001), 7)
        );
        let mut market = order(Origin::Other, OrdStatus::New);
        (market.ord_type, market.side) = (Some(OrdType::Market), Side::Sell);
        let other = said(market);
        assert_eq!(other[0].speaker, Speaker::Other);
        assert_eq!(other[0].text, "600519 200 股市价卖出（其他终端）");
        assert_eq!(said(order(Origin::Chan, OrdStatus::New))[0].speaker, Speaker::Chan);
    }

    #[test]
    fn fills_queues_and_endings_are_told_in_the_systems_words() {
        let tz = "Asia/Shanghai";
        let fill = OrderEvent::Fill {
            order: order(Origin::Chan, OrdStatus::PartiallyFilled),
            qty: 200,
            price: Some(px("1523.10")),
        };
        let m = describe(&fill, tz);
        assert_eq!(
            (m[0].speaker, m[0].text.as_str()),
            (Speaker::Fill, "成交 600519 买入 200 股 @1,523.10（昆仑酱）")
        );
        let no_price = OrderEvent::Fill {
            order: order(Origin::Other, OrdStatus::PartiallyFilled),
            qty: 100,
            price: None,
        };
        assert_eq!(describe(&no_price, tz)[0].text, "成交 600519 买入 100 股（其他终端）");
        // A queued order says when it is sent: 09:29 Shanghai time is 01:29 UTC.
        let mut queued = order(Origin::Other, OrdStatus::PendingNew);
        queued.queued = true;
        queued.release_at_us = Some(1_796_000_000_000_000 / 86_400_000_000 * 86_400_000_000 + 5_340_000_000);
        let m = describe(&OrderEvent::Queued { order: queued.clone() }, tz);
        assert_eq!(m[0].text, "队列单：600519 买入 200 股，将于09:29送出");
        queued.release_at_us = None;
        assert_eq!(
            describe(&OrderEvent::Queued { order: queued.clone() }, tz)[0].text,
            "队列单：600519 买入 200 股"
        );
        assert_eq!(
            describe(&OrderEvent::Released { order: queued.clone() }, tz)[0].text,
            "队列单已送出：600519 买入 200 股"
        );
        let rejected = OrderEvent::Rejected {
            order: queued.clone(),
            reason: "price".into(),
        };
        assert_eq!(describe(&rejected, tz)[0].text, "委托被拒：600519 买入 200 股，price");
        assert_eq!(
            describe(&OrderEvent::CancelSent { order: queued }, tz)[0].text,
            "撤单已送出：600519 买入 200 股"
        );
        // An order ends in words only when it was cancelled, expired or done for the day.
        let done = |status| {
            describe(
                &OrderEvent::Done {
                    order: order(Origin::Player, status),
                },
                tz,
            )
        };
        assert_eq!(done(OrdStatus::Canceled)[0].text, "委托已撤销：600519 买入 200 股");
        assert_eq!(done(OrdStatus::Expired)[0].text, "委托已过期：600519 买入 200 股");
        assert!(done(OrdStatus::Filled).is_empty() && done(OrdStatus::Rejected).is_empty());
    }
}
