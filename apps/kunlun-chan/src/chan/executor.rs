//! Carries a decision out. This is the only file that sends an order or a cancel, and it does so
//! through an [`OrderSink`] the caller passes in: the trading App's session in the window, a recorder
//! in the tests. The rules of the scope and the format run first; what remains is sent, marked as
//! hers, recorded and told in the message feed.

use kunlun_client::{Market, NewOrderRequest, Price, Side};
use kunlun_trading_app::app::TradingApp;
use kunlun_trading_app::model::lots::is_cna;

use super::decision::{Action, Decision, PriceSpec};
use super::fixer::{fix, Note};
use super::messages::{price_text, Message, MessageLog, Speaker};
use super::origins::Origins;
use super::scope::{check, SkipReason, Verdict};
use super::trades::{DecisionRecord, Trades};
use super::view::{AccountView, Origin};
use super::watchlist::{AddedBy, WatchError, Watchlist};
use crate::i18n::ZH;

/// Where an order or a cancel goes.
pub trait OrderSink {
    /// Sends a new order; the `client_ref` it was given.
    fn new_order(&mut self, req: NewOrderRequest, now_us: u64) -> Result<u32, String>;
    /// Sends a cancel of an order; the `client_ref` of the request.
    fn cancel(&mut self, order_id: u64, now_us: u64) -> Result<u32, String>;
}

/// The trading App's session as an [`OrderSink`]: the order is sent as the order form sends it and
/// listed as a pending row at once.
pub struct AppSink<'a>(pub &'a mut TradingApp);

impl OrderSink for AppSink<'_> {
    fn new_order(&mut self, req: NewOrderRequest, now_us: u64) -> Result<u32, String> {
        let result = match self.0.session() {
            Some(session) => session.new_order(req.clone()).map_err(|e| e.to_string()),
            None => return Err(ZH.skip_no_session.to_string()),
        };
        match &result {
            Ok(client_ref) => {
                tracing::info!(
                    "chan.exec: order.sent ref={client_ref} symbol={} side={:?} type={:?} price={} qty={}",
                    req.symbol,
                    req.side,
                    req.ord_type,
                    req.price,
                    req.qty
                );
                self.0.orders.on_order_sent(*client_ref, &req, now_us);
            }
            Err(e) => tracing::warn!("chan.exec: order.not_sent err=\"{e}\""),
        }
        result
    }

    fn cancel(&mut self, order_id: u64, now_us: u64) -> Result<u32, String> {
        let result = match self.0.session() {
            Some(session) => session.cancel(order_id).map_err(|e| e.to_string()),
            None => return Err(ZH.skip_no_session.to_string()),
        };
        match &result {
            Ok(client_ref) => {
                tracing::info!("chan.exec: cancel.sent ref={client_ref} oid={order_id}");
                self.0.orders.on_request_sent(*client_ref, order_id, true, now_us);
            }
            Err(e) => tracing::warn!("chan.exec: cancel.not_sent oid={order_id} err=\"{e}\""),
        }
        result
    }
}

/// What a decision touched that is not hers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Touched {
    /// An order of the player
    PlayerOrder(u64),
    /// An order of another terminal
    OtherOrder(u64),
    /// Shares of the player's holding
    PlayerPosition(String),
}

/// What came of a decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecOutcome {
    /// An order or a cancel was sent
    Sent {
        /// The `client_ref` of the request
        client_ref: u32,
        /// What of the player's or another terminal's it touched
        touched: Option<Touched>,
    },
    /// The watch list changed
    StateChanged,
    /// She chose to do nothing
    Held,
    /// Nothing was done, for a reason
    Skipped(SkipReason),
    /// The send failed
    SendFailed(String),
}

/// What the executor needs of the world.
pub struct ExecCtx<'a> {
    /// Where orders go
    pub sink: &'a mut dyn OrderSink,
    /// The account
    pub view: &'a AccountView,
    /// The watch list
    pub watch: &'a mut Watchlist,
    /// The marks of the orders
    pub origins: &'a mut Origins,
    /// Her decisions and lots
    pub trades: &'a mut Trades,
    /// The message feed
    pub messages: &'a mut MessageLog,
    /// The time
    pub now_us: u64,
    /// The program is paused
    pub paused: bool,
    /// The name of the round the decision belongs to
    pub turn: &'a str,
}

/// The text a skip is told with.
pub fn skip_text(reason: SkipReason) -> &'static str {
    match reason {
        SkipReason::NotAShare => ZH.skip_not_a_share,
        SkipReason::Restricted(_) => ZH.skip_restricted,
        SkipReason::NotWatched => ZH.skip_not_watched,
        SkipReason::QtyZero => ZH.skip_qty_zero,
        SkipReason::BadPrice => ZH.skip_bad_price,
        SkipReason::Paused => ZH.skip_paused,
        SkipReason::UnknownOrder => ZH.skip_unknown_order,
        SkipReason::WatchRejected(_) => ZH.skip_watch_rejected,
        SkipReason::NotOnList => ZH.skip_not_on_list,
        SkipReason::NoSession => ZH.skip_no_session,
    }
}

/// `R2 价值区突破` for a rule of the method, the text for another, `决策` for none.
fn rule_label(rule: Option<&str>) -> String {
    use super::signals::Rule;
    match rule.map(str::trim).filter(|r| !r.is_empty()) {
        Some(r) => [Rule::R1, Rule::R2, Rule::R3, Rule::R4]
            .into_iter()
            .find(|k| r.eq_ignore_ascii_case(k.name()))
            .map_or_else(|| r.to_string(), |k| format!("{} {}", k.name(), k.title())),
        None => ZH.exec_default_title.to_string(),
    }
}

fn price_word(spec: &PriceSpec, sent: Option<Price>) -> String {
    match (spec, sent) {
        (PriceSpec::Market, _) => ZH.market_order.to_string(),
        (PriceSpec::Limit(p), sent) => price_text(sent.unwrap_or(*p)),
    }
}

fn note_text(n: Note) -> &'static str {
    match n {
        Note::Lots => ZH.exec_note_lots,
        Note::Cent => ZH.exec_note_cent,
    }
}

/// The time and the symbol a message is about.
fn message(ctx: &ExecCtx<'_>, speaker: Speaker, text: String, symbol: Option<&str>) -> Message {
    Message {
        ts_us: ctx.now_us,
        speaker,
        text,
        symbol: symbol.map(str::to_string),
        order_id: None,
    }
}

fn action_word(a: Action) -> &'static str {
    match a {
        Action::Buy => ZH.buy,
        Action::Sell => ZH.sell,
        Action::Cancel => ZH.exec_cancel,
        Action::Watch => ZH.exec_watch,
        Action::Unwatch => ZH.exec_unwatch,
        Action::Hold => ZH.exec_hold,
    }
}

/// Carries decisions out.
pub struct Executor;

impl Executor {
    /// Carries out `d`, which she said `say` about; every outcome is told in the feed.
    pub fn apply(d: &Decision, say: &str, ctx: &mut ExecCtx<'_>) -> ExecOutcome {
        if d.action == Action::Hold {
            return ExecOutcome::Held;
        }
        if ctx.paused {
            return Self::skip(d, SkipReason::Paused, say, ctx);
        }
        if let Verdict::Deny(reason) = check(d, ctx.view, ctx.watch) {
            return Self::skip(d, reason, say, ctx);
        }
        match d.action {
            Action::Buy | Action::Sell => Self::order(d, say, ctx),
            Action::Cancel => Self::cancel(d, say, ctx),
            Action::Watch => Self::watch(d, say, ctx),
            Action::Unwatch => Self::unwatch(d, ctx),
            Action::Hold => ExecOutcome::Held,
        }
    }

    /// Tells that `d` was not carried out and keeps the record.
    fn skip(d: &Decision, reason: SkipReason, say: &str, ctx: &mut ExecCtx<'_>) -> ExecOutcome {
        let subject = d
            .symbol
            .clone()
            .unwrap_or_else(|| d.order_id.map(|i| format!("#{i}")).unwrap_or_default());
        let text = format!(
            "{}{} {}，{}：{}",
            ZH.exec_wanted,
            action_word(d.action),
            subject,
            ZH.exec_skipped,
            skip_text(reason)
        );
        let m = message(ctx, Speaker::System, text, d.symbol.as_deref());
        ctx.messages.push(m);
        tracing::info!("chan.exec: skipped action={} reason={reason:?}", d.action.word());
        let record = Self::record_of(d, say, ctx, None, None, None, Some(format!("{reason:?}")));
        ctx.trades.record_decision(record);
        ExecOutcome::Skipped(reason)
    }

    #[allow(clippy::too_many_arguments)]
    fn record_of(
        d: &Decision,
        say: &str,
        ctx: &mut ExecCtx<'_>,
        qty_sent: Option<u64>,
        price_sent: Option<String>,
        client_ref: Option<u32>,
        skipped: Option<String>,
    ) -> DecisionRecord {
        DecisionRecord {
            id: ctx.trades.next_decision_id(ctx.view.day),
            ts_us: ctx.now_us,
            turn: ctx.turn.to_string(),
            action: d.action.word().to_string(),
            symbol: d.symbol.clone(),
            qty_req: d.qty,
            qty_sent,
            price_req: d.price.map(|p| match p {
                PriceSpec::Market => "market".to_string(),
                PriceSpec::Limit(p) => p.to_string(),
            }),
            price_sent,
            rule: d.rule.clone(),
            confidence: d.confidence,
            client_ref,
            skipped,
            say: say.to_string(),
        }
    }

    /// A buy or a sell.
    fn order(d: &Decision, say: &str, ctx: &mut ExecCtx<'_>) -> ExecOutcome {
        let (Some(symbol), Some(qty_req), Some(spec)) = (d.symbol.as_deref(), d.qty, d.price.as_ref()) else {
            return Self::skip(d, SkipReason::NotAShare, say, ctx);
        };
        let side = if d.action == Action::Buy { Side::Buy } else { Side::Sell };
        let holding = ctx.view.holding(symbol);
        let sellable = holding.map(|h| u64::try_from(h.sellable_today).unwrap_or(0));
        let fixed = fix(side, qty_req, spec, sellable);
        if fixed.qty == 0 {
            return Self::skip(d, SkipReason::QtyZero, say, ctx);
        }
        let req = match (spec, fixed.price) {
            (PriceSpec::Market, _) => NewOrderRequest::market_order(Market::CnA, symbol, side, fixed.qty),
            (PriceSpec::Limit(_), Some(p)) => NewOrderRequest::limit(Market::CnA, symbol, side, p, fixed.qty),
            (PriceSpec::Limit(_), None) => return Self::skip(d, SkipReason::BadPrice, say, ctx),
        };
        debug_assert!(is_cna(req.market, &req.symbol));
        // What of the player's she touches: shares beyond her own lots when she sells.
        let touched = (side == Side::Sell)
            .then(|| {
                let hers = ctx.trades.lots_remaining(symbol);
                holding
                    .filter(|h| h.qty > 0 && fixed.qty > hers)
                    .map(|_| Touched::PlayerPosition(symbol.to_string()))
            })
            .flatten();
        let client_ref = match ctx.sink.new_order(req, ctx.now_us) {
            Ok(r) => r,
            Err(e) => return Self::send_failed(d, say, e, ctx),
        };
        ctx.origins.record_sent(client_ref, Origin::Chan, ctx.view.day);
        let price_sent = fixed.price.map(|p| p.to_string());
        let record = Self::record_of(d, say, ctx, Some(fixed.qty), price_sent, Some(client_ref), None);
        ctx.trades.record_decision(record);
        let mut text = if touched.is_some() {
            format!(
                "【{}】{symbol} {} {}｜{}：{}",
                ZH.exec_touch_position,
                action_word(d.action),
                fixed.qty,
                ZH.exec_reason,
                if say.is_empty() { ZH.exec_no_reason } else { say }
            )
        } else {
            let mut t = format!(
                "【{}】{} {} {symbol} @{}",
                rule_label(d.rule.as_deref()),
                action_word(d.action),
                fixed.qty,
                price_word(spec, fixed.price)
            );
            if !say.is_empty() {
                t.push_str(&format!("｜{}：{say}", ZH.exec_basis));
            }
            if let Some(c) = d.confidence {
                t.push_str(&format!("｜{} {c}", ZH.exec_confidence));
            }
            t
        };
        for n in &fixed.notes {
            text.push_str(&format!("（{}）", note_text(*n)));
        }
        let m = message(ctx, Speaker::Chan, text, Some(symbol));
        ctx.messages.push(m);
        ExecOutcome::Sent { client_ref, touched }
    }

    fn send_failed(d: &Decision, say: &str, error: String, ctx: &mut ExecCtx<'_>) -> ExecOutcome {
        let text = format!(
            "{}：{} {}｜{error}",
            ZH.exec_send_failed,
            action_word(d.action),
            d.symbol.as_deref().unwrap_or_default()
        );
        let m = message(ctx, Speaker::System, text, d.symbol.as_deref());
        ctx.messages.push(m);
        let record = Self::record_of(d, say, ctx, None, None, None, Some("send failed".to_string()));
        ctx.trades.record_decision(record);
        ExecOutcome::SendFailed(error)
    }

    /// A cancel of an order of any origin.
    fn cancel(d: &Decision, say: &str, ctx: &mut ExecCtx<'_>) -> ExecOutcome {
        let Some(order_id) = d.order_id else {
            return Self::skip(d, SkipReason::UnknownOrder, say, ctx);
        };
        let Some(order) = ctx.view.orders.iter().find(|o| o.order_id == Some(order_id)) else {
            return Self::skip(d, SkipReason::UnknownOrder, say, ctx);
        };
        let (symbol, origin) = (order.symbol.clone(), order.origin);
        let client_ref = match ctx.sink.cancel(order_id, ctx.now_us) {
            Ok(r) => r,
            Err(e) => return Self::send_failed(d, say, e, ctx),
        };
        let mut record_d = d.clone();
        record_d.symbol = Some(symbol.clone());
        let record = Self::record_of(&record_d, say, ctx, None, None, Some(client_ref), None);
        ctx.trades.record_decision(record);
        let touched = match origin {
            Origin::Chan => None,
            Origin::Player => Some(Touched::PlayerOrder(order_id)),
            Origin::Other => Some(Touched::OtherOrder(order_id)),
        };
        let title = match origin {
            Origin::Chan => ZH.exec_cancel,
            Origin::Player => ZH.exec_touch_order,
            Origin::Other => ZH.exec_touch_other,
        };
        let mut text = format!("【{title}】{} #{order_id} {symbol}", ZH.exec_cancel);
        if touched.is_some() {
            text.push_str(&format!(
                "｜{}：{}",
                ZH.exec_reason,
                if say.is_empty() { ZH.exec_no_reason } else { say }
            ));
        } else if !say.is_empty() {
            text.push_str(&format!("｜{}：{say}", ZH.exec_basis));
        }
        let m = message(ctx, Speaker::Chan, text, Some(&symbol));
        ctx.messages.push(m);
        ExecOutcome::Sent { client_ref, touched }
    }

    fn watch(d: &Decision, say: &str, ctx: &mut ExecCtx<'_>) -> ExecOutcome {
        let Some(symbol) = d.symbol.as_deref() else {
            return Self::skip(d, SkipReason::NotAShare, say, ctx);
        };
        let reason = d.rule.clone().filter(|r| !r.trim().is_empty());
        match ctx.watch.add(symbol, AddedBy::Chan, ctx.now_us, reason.clone()) {
            Ok(()) => {}
            Err(e @ (WatchError::NotAShare | WatchError::Duplicate | WatchError::PlayerFull)) => {
                return Self::skip(d, SkipReason::WatchRejected(e), say, ctx);
            }
        }
        let record = Self::record_of(d, say, ctx, None, None, None, None);
        ctx.trades.record_decision(record);
        let mut text = format!("【{}】{symbol}", ZH.exec_watch);
        if let Some(r) = reason {
            text.push_str(&format!("｜{}：{r}", ZH.exec_reason));
        }
        let m = message(ctx, Speaker::Chan, text, Some(symbol));
        ctx.messages.push(m);
        ExecOutcome::StateChanged
    }

    fn unwatch(d: &Decision, ctx: &mut ExecCtx<'_>) -> ExecOutcome {
        let Some(symbol) = d.symbol.as_deref() else {
            return Self::skip(d, SkipReason::NotAShare, "", ctx);
        };
        let by = ctx.watch.get(symbol).map(|i| i.by);
        if !ctx.watch.remove(symbol) {
            return Self::skip(d, SkipReason::NotOnList, "", ctx);
        }
        let record = Self::record_of(d, "", ctx, None, None, None, None);
        ctx.trades.record_decision(record);
        let mut text = format!("【{}】{symbol}", ZH.exec_unwatch);
        if by == Some(AddedBy::Player) {
            text.push_str(&format!("（{}）", ZH.exec_unwatch_player));
        }
        let m = message(ctx, Speaker::Chan, text, Some(symbol));
        ctx.messages.push(m);
        ExecOutcome::StateChanged
    }

    /// Cancels every open or queued order of hers; how many cancels were sent.
    pub fn cancel_hers(ctx: &mut ExecCtx<'_>) -> usize {
        let ids: Vec<(u64, String)> = ctx
            .view
            .orders
            .iter()
            .filter(|o| o.origin == Origin::Chan && o.is_open() && !o.cancel_sent)
            .filter_map(|o| o.order_id.map(|id| (id, o.symbol.clone())))
            .collect();
        let mut sent = 0;
        for (id, symbol) in ids {
            match ctx.sink.cancel(id, ctx.now_us) {
                Ok(_) => {
                    sent += 1;
                    let m = message(
                        ctx,
                        Speaker::Chan,
                        format!("【{}】{} #{id} {symbol}", ZH.exec_cancel, ZH.exec_cancel),
                        Some(&symbol),
                    );
                    ctx.messages.push(m);
                }
                Err(e) => tracing::warn!("chan.exec: cancel.failed oid={id} err=\"{e}\""),
            }
        }
        sent
    }
}

/// A sink that records what it was told and never sends anything.
#[cfg(test)]
pub struct Recorder {
    /// The orders asked for
    pub orders: Vec<NewOrderRequest>,
    /// The cancels asked for
    pub cancels: Vec<u64>,
    /// The next `client_ref`
    pub next_ref: u32,
    /// The error to answer with, when set
    pub fail: Option<String>,
}

#[cfg(test)]
impl Recorder {
    pub fn new() -> Self {
        Recorder {
            orders: Vec::new(),
            cancels: Vec::new(),
            next_ref: 100,
            fail: None,
        }
    }
}

#[cfg(test)]
impl Default for Recorder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
impl OrderSink for Recorder {
    fn new_order(&mut self, req: NewOrderRequest, _now_us: u64) -> Result<u32, String> {
        if let Some(e) = &self.fail {
            return Err(e.clone());
        }
        self.orders.push(req);
        self.next_ref += 1;
        Ok(self.next_ref)
    }

    fn cancel(&mut self, order_id: u64, _now_us: u64) -> Result<u32, String> {
        if let Some(e) = &self.fail {
            return Err(e.clone());
        }
        self.cancels.push(order_id);
        self.next_ref += 1;
        Ok(self.next_ref)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use kunlun_client::{OrdStatus, OrdType};

    use super::*;
    use crate::chan::decision::parse;
    use crate::chan::scope::SkipReason;
    use crate::chan::view::{Holding, OrderView, Restriction};

    const NOW: u64 = 1_800_000_000_000_000;
    const DAY: u32 = 20_261_209;

    fn px(text: &str) -> Price {
        text.parse().unwrap()
    }

    fn holding(symbol: &str, qty: i64, sellable: i64, last: &str) -> Holding {
        Holding {
            symbol: symbol.to_string(),
            name: None,
            qty,
            q_open: qty,
            sellable_today: sellable,
            avg_cost: Some(px("10")),
            last: Some(px(last)),
            prev_close: None,
            unrealized: None,
            has_target: false,
        }
    }

    fn open_order(id: u64, symbol: &str, origin: Origin) -> OrderView {
        OrderView {
            order_id: Some(id),
            client_ref: None,
            symbol: symbol.to_string(),
            side: Side::Sell,
            ord_type: Some(OrdType::Limit),
            price: Some(px("12")),
            qty: 100,
            cum_qty: 0,
            leaves_qty: 100,
            avg_px: None,
            status: OrdStatus::New,
            queued: false,
            release_at_us: None,
            origin,
            updated_us: NOW,
            reject: None,
            cancel_sent: false,
        }
    }

    struct World {
        sink: Recorder,
        view: AccountView,
        watch: Watchlist,
        origins: Origins,
        trades: Trades,
        messages: MessageLog,
        paused: bool,
    }

    impl World {
        fn new() -> Self {
            let mut watch = Watchlist::default();
            watch.add("600519", AddedBy::Chan, 1, None).unwrap();
            World {
                sink: Recorder::new(),
                view: AccountView {
                    now_us: NOW,
                    day: DAY,
                    trading_day: true,
                    holdings: vec![holding("000001", 500, 500, "11.31")],
                    orders: vec![
                        open_order(9001, "000001", Origin::Player),
                        open_order(9002, "300750", Origin::Other),
                        open_order(9003, "600036", Origin::Chan),
                    ],
                    restricted: BTreeMap::from([("002594".to_string(), Restriction::Target)]),
                    ..AccountView::default()
                },
                watch,
                origins: Origins::default(),
                trades: Trades::default(),
                messages: MessageLog::default(),
                paused: false,
            }
        }

        fn run(&mut self, reply: &str) -> ExecOutcome {
            let parsed = parse(reply);
            let d = parsed.decision.expect("a decision");
            let mut ctx = ExecCtx {
                sink: &mut self.sink,
                view: &self.view,
                watch: &mut self.watch,
                origins: &mut self.origins,
                trades: &mut self.trades,
                messages: &mut self.messages,
                now_us: NOW,
                paused: self.paused,
                turn: "event",
            };
            Executor::apply(&d, &parsed.say, &mut ctx)
        }

        fn said(&self) -> Vec<String> {
            self.messages.visible().map(|m| m.text.clone()).collect()
        }
    }

    fn block(lines: &str, say: &str) -> String {
        format!("<decision>\n{lines}\n</decision>\n{say}")
    }

    #[test]
    fn a_buy_goes_out_formatted_marked_as_hers_recorded_and_told() {
        let mut w = World::new();
        let out = w.run(&block(
            "action: buy\nsymbol: 600519\nqty: 250\nprice: 1523.104\nstop: 1505.00\ntarget: 1560\nrule: R2\nconfidence: 70",
            "好耶，放量站上价值区上沿！",
        ));
        assert_eq!(
            out,
            ExecOutcome::Sent {
                client_ref: 101,
                touched: None
            }
        );
        // One order: 200 shares at 1523.10, a limit on the tick.
        assert_eq!(w.sink.orders.len(), 1);
        let req = &w.sink.orders[0];
        assert_eq!(
            (req.symbol.as_str(), req.side, req.ord_type, req.qty),
            ("600519", Side::Buy, OrdType::Limit, 200)
        );
        assert_eq!(req.price, px("1523.10"));
        assert_eq!(req.market, Some(Market::CnA));
        // Marked as hers before the order is seen.
        assert_eq!(w.origins.origin_of(None, Some(101)), Origin::Chan);
        // Recorded with what was asked and what was sent.
        let r = &w.trades.decisions()[0];
        assert_eq!((r.qty_req, r.qty_sent, r.client_ref), (Some(250), Some(200), Some(101)));
        assert_eq!(r.price_sent.as_deref(), Some("1523.10"));
        assert_eq!((r.rule.as_deref(), r.confidence), (Some("R2"), Some(70)));
        // Told in the format of the feed, with the notes of the fixing; a stop or a target she
        // wrote into the block is passed over.
        assert_eq!(
            w.said(),
            vec![
                "【R2 价值区突破】买入 200 600519 @1,523.10｜依据：好耶，放量站上价值区上沿！｜信心 70（数量已按100股取整）（价格已取整到0.01）"
            ]
        );
        assert_eq!(w.messages.visible().next().map(|m| m.speaker), Some(Speaker::Chan));

        // A market sell of part of what the player holds touches the player's position.
        let out = w.run(&block(
            "action: sell\nsymbol: 000001\nqty: 300\nprice: market",
            "先落袋一部分。",
        ));
        assert_eq!(
            out,
            ExecOutcome::Sent {
                client_ref: 102,
                touched: Some(Touched::PlayerPosition("000001".to_string()))
            }
        );
        assert_eq!(w.sink.orders[1].ord_type, OrdType::Market);
        assert_eq!(w.said()[1], "【处理你的持仓】000001 卖出 300｜理由：先落袋一部分。");
        // Without a reason the feed says so.
        w.run(&block("action: sell\nsymbol: 000001\nqty: 100\nprice: market", ""));
        assert_eq!(w.said()[2], "【处理你的持仓】000001 卖出 100｜理由：（未说明理由）");
    }

    #[test]
    fn selling_what_she_bought_herself_does_not_touch_the_players_position() {
        let mut w = World::new();
        w.trades.on_buy_fill("000001", 300, px("10.50"), None, NOW, DAY);
        let out = w.run(&block(
            "action: sell\nsymbol: 000001\nqty: 300\nprice: market",
            "到了。",
        ));
        assert_eq!(
            out,
            ExecOutcome::Sent {
                client_ref: 101,
                touched: None
            }
        );
        assert!(
            w.said()[0].starts_with("【决策】卖出 300 000001 @市价"),
            "{:?}",
            w.said()
        );
        // Odd lot: the whole sellable quantity goes as it is.
        w.view.holdings = vec![holding("000001", 250, 250, "11.31")];
        w.run(&block("action: sell\nsymbol: 000001\nqty: 250\nprice: market", ""));
        assert_eq!(w.sink.orders[1].qty, 250);
        // A sell that rounds to nothing is not sent.
        w.view.holdings = vec![holding("000001", 250, 150, "11.31")];
        let out = w.run(&block("action: sell\nsymbol: 000001\nqty: 50\nprice: market", ""));
        assert_eq!(out, ExecOutcome::Skipped(SkipReason::QtyZero));
        assert_eq!(w.sink.orders.len(), 2);
    }

    #[test]
    fn a_cancel_cancels_an_order_of_any_origin_and_explains_one_that_is_not_hers() {
        let mut w = World::new();
        let out = w.run(&block("action: cancel\norder_id: 9001", "这单价格追高了。"));
        assert_eq!(
            out,
            ExecOutcome::Sent {
                client_ref: 101,
                touched: Some(Touched::PlayerOrder(9001))
            }
        );
        assert_eq!(w.sink.cancels, vec![9001]);
        assert_eq!(w.said()[0], "【处理你的挂单】撤销 #9001 000001｜理由：这单价格追高了。");
        let out = w.run(&block("action: cancel\norder_id: 9002", "同上。"));
        assert!(matches!(
            out,
            ExecOutcome::Sent {
                touched: Some(Touched::OtherOrder(9002)),
                ..
            }
        ));
        assert!(w.said()[1].starts_with("【处理其他终端的挂单】"));
        let out = w.run(&block("action: cancel\norder_id: 9003", ""));
        assert!(matches!(out, ExecOutcome::Sent { touched: None, .. }));
        assert_eq!(w.sink.cancels, vec![9001, 9002, 9003]);
        // An order that is not there is not cancelled.
        let out = w.run(&block("action: cancel\norder_id: 1", ""));
        assert_eq!(out, ExecOutcome::Skipped(SkipReason::UnknownOrder));
        assert_eq!(w.sink.cancels.len(), 3);
    }

    #[test]
    fn a_restricted_symbol_is_never_touched_by_any_action() {
        let mut w = World::new();
        w.watch.add("002594", AddedBy::Chan, 1, None).unwrap();
        w.view.orders.push(open_order(9004, "002594", Origin::Player));
        for lines in [
            "action: buy\nsymbol: 002594\nqty: 100\nprice: market",
            "action: sell\nsymbol: 002594\nqty: 100\nprice: market",
            "action: cancel\norder_id: 9004",
        ] {
            let out = w.run(&block(lines, ""));
            assert_eq!(
                out,
                ExecOutcome::Skipped(SkipReason::Restricted(Restriction::Target)),
                "{lines}"
            );
        }
        assert!(w.sink.orders.is_empty() && w.sink.cancels.is_empty());
        assert_eq!(w.said().len(), 3);
        assert!(
            w.said()[0].contains("该商品当日有目标或任务，她不能动"),
            "{:?}",
            w.said()
        );
        // The refusals are on the record.
        assert_eq!(w.trades.decisions().len(), 3);
        assert!(w.trades.decisions().iter().all(|d| d.skipped.is_some()));
    }

    #[test]
    fn a_new_entry_outside_the_watchlist_is_skipped_but_watch_then_buy_works() {
        let mut w = World::new();
        let buy = block("action: buy\nsymbol: 300059\nqty: 100\nprice: market", "");
        assert_eq!(w.run(&buy), ExecOutcome::Skipped(SkipReason::NotWatched));
        assert!(w.sink.orders.is_empty());
        assert_eq!(
            w.run(&block("action: watch\nsymbol: 300059\nrule: R3 形成中", "")),
            ExecOutcome::StateChanged
        );
        assert_eq!(
            w.watch.get("300059").map(|i| (i.by, i.reason.clone())),
            Some((AddedBy::Chan, Some("R3 形成中".to_string())))
        );
        assert!(matches!(w.run(&buy), ExecOutcome::Sent { .. }));
        // The watch list rejects what is not an A-share, and what is on it already.
        assert_eq!(
            w.run(&block("action: watch\nsymbol: 300059", "")),
            ExecOutcome::Skipped(SkipReason::WatchRejected(WatchError::Duplicate))
        );
        // She may take off a symbol the player put there, and it is said so.
        w.watch.add("600036", AddedBy::Player, 1, None).unwrap();
        assert_eq!(
            w.run(&block("action: unwatch\nsymbol: 600036", "")),
            ExecOutcome::StateChanged
        );
        assert!(!w.watch.contains("600036"));
        assert!(w.said().last().unwrap().contains("移除观察") && w.said().last().unwrap().contains("玩家加入的"));
        assert_eq!(
            w.run(&block("action: unwatch\nsymbol: 600036", "")),
            ExecOutcome::Skipped(SkipReason::NotOnList)
        );
    }

    #[test]
    fn a_failed_send_is_told_and_recorded_and_a_pause_sends_nothing() {
        let mut w = World::new();
        w.sink.fail = Some("连接中断".to_string());
        let out = w.run(&block("action: buy\nsymbol: 600519\nqty: 100\nprice: market", ""));
        assert_eq!(out, ExecOutcome::SendFailed("连接中断".to_string()));
        assert!(w.said()[0].starts_with("送单失败：买入 600519｜连接中断"));
        assert_eq!(w.trades.decisions()[0].skipped.as_deref(), Some("send failed"));
        assert!(w.origins.is_empty());
        w.sink.fail = None;
        w.paused = true;
        let out = w.run(&block("action: buy\nsymbol: 600519\nqty: 100\nprice: market", ""));
        assert_eq!(out, ExecOutcome::Skipped(SkipReason::Paused));
        assert!(w.sink.orders.is_empty());
        // Holding is always allowed and says nothing.
        assert_eq!(w.run(&block("action: hold", "")), ExecOutcome::Held);
        // A price that rounds to nothing is no order.
        w.paused = false;
        assert_eq!(
            w.run(&block("action: buy\nsymbol: 600519\nqty: 100\nprice: 0.001", "")),
            ExecOutcome::Skipped(SkipReason::BadPrice)
        );
    }

    #[test]
    fn her_open_orders_are_cancelled_together_on_request() {
        let mut w = World::new();
        w.view.orders = vec![
            open_order(9003, "600036", Origin::Chan),
            open_order(9005, "600519", Origin::Chan),
            open_order(9001, "000001", Origin::Player),
        ];
        let mut ctx = ExecCtx {
            sink: &mut w.sink,
            view: &w.view,
            watch: &mut w.watch,
            origins: &mut w.origins,
            trades: &mut w.trades,
            messages: &mut w.messages,
            now_us: NOW,
            paused: true,
            turn: "pause",
        };
        assert_eq!(Executor::cancel_hers(&mut ctx), 2);
        assert_eq!(w.sink.cancels, vec![9003, 9005], "only hers");
        assert!(w.sink.orders.is_empty());
    }

    #[test]
    fn what_the_executor_tells_is_in_the_embedded_font() {
        use ab_glyph::{Font, FontRef};
        let definitions = kunlun_trading_app::fonts::definitions();
        let fonts: Vec<FontRef> = definitions
            .font_data
            .values()
            .map(|d| FontRef::try_from_slice(&d.font).unwrap())
            .collect();
        let mut w = World::new();
        w.run(&block(
            "action: buy\nsymbol: 600519\nqty: 250\nprice: 1523.104\nrule: R2\nconfidence: 70",
            "好耶！",
        ));
        w.run(&block("action: sell\nsymbol: 000001\nqty: 300\nprice: market", ""));
        w.run(&block("action: cancel\norder_id: 9002", ""));
        w.run(&block("action: unwatch\nsymbol: 600519", ""));
        for text in w.said() {
            for c in text.chars().filter(|c| !c.is_whitespace() && !c.is_ascii()) {
                assert!(
                    fonts.iter().any(|f| f.glyph_id(c).0 != 0),
                    "{c:?} of {text:?} is in no font"
                );
            }
        }
    }
}
