//! The account as the program sees it at one moment: a plain snapshot of the trading App's models
//! (positions, orders, restricted symbols). It is the only place that reads those models; every
//! rule after it takes an [`AccountView`].

use std::collections::BTreeMap;

use chrono::{Datelike, Weekday};
use kunlun_client::{Amount, Market, OrdStatus, OrdType, Price, Side, TodayStatus, TradeClass};
use kunlun_trading_app::app::TradingApp;
use kunlun_trading_app::model::chart::day_date;
use kunlun_trading_app::model::instruments::InstrumentBook;
use kunlun_trading_app::model::lots::is_cna;
use kunlun_trading_app::model::market::market_symbol;
use kunlun_trading_app::model::orders::OrderRow;
use kunlun_trading_app::model::positions::{shanghai_day, PositionRow};
use kunlun_trading_app::model::ticket::close_cap;

use super::origins::Origins;

/// Who sent an order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Origin {
    /// The program
    Chan,
    /// The player, in this window
    Player,
    /// Another terminal of the account
    Other,
}

/// Why the program may not trade a symbol on its own: the player or the manager set it up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restriction {
    /// The symbol has an active target
    Target,
    /// The symbol is in a task in progress
    Task,
    /// Both
    Both,
}

/// One A-share position.
#[derive(Debug, Clone, PartialEq)]
pub struct Holding {
    /// Six-digit code
    pub symbol: String,
    /// Short name, when the instrument master has one
    pub name: Option<String>,
    /// Shares held (negative: short)
    pub qty: i64,
    /// Shares at the start of the day
    pub q_open: i64,
    /// Shares that may be sold today (T+1 and the shares sold today taken out; working orders not)
    pub sellable_today: i64,
    /// Average cost with charges
    pub avg_cost: Option<Price>,
    /// Latest price
    pub last: Option<Price>,
    /// Previous close
    pub prev_close: Option<Price>,
    /// Unrealized PnL at the latest price
    pub unrealized: Option<Amount>,
    /// The symbol has an active target
    pub has_target: bool,
}

/// A position as the day began, also when it has since been sold out.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenHolding {
    /// Six-digit code
    pub symbol: String,
    /// Shares at the start of the day (negative: short)
    pub q_open: i64,
    /// Previous close
    pub prev_close: Option<Price>,
    /// Latest price
    pub last: Option<Price>,
}

/// The latest price of a holding and whether it can be acted on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quote {
    /// The latest price
    pub last: Price,
    /// When the window received it (unix microseconds)
    pub received_us: u64,
    /// The value is fresh and not cut off from the market
    pub usable: bool,
}

/// One A-share order.
#[derive(Debug, Clone, PartialEq)]
pub struct OrderView {
    /// Order ID; `None` until the server assigned one
    pub order_id: Option<u64>,
    /// `client_ref` of the request that made it; only an order sent from this window has one
    pub client_ref: Option<u32>,
    /// Six-digit code
    pub symbol: String,
    /// Side
    pub side: Side,
    /// Order type
    pub ord_type: Option<OrdType>,
    /// Limit price
    pub price: Option<Price>,
    /// Shares ordered
    pub qty: u64,
    /// Shares filled
    pub cum_qty: u64,
    /// Shares open
    pub leaves_qty: u64,
    /// Average fill price
    pub avg_px: Option<Price>,
    /// Status
    pub status: OrdStatus,
    /// Waits in the off-hours queue
    pub queued: bool,
    /// When a queued order is sent (unix microseconds)
    pub release_at_us: Option<u64>,
    /// Who sent it
    pub origin: Origin,
    /// Last change (unix microseconds)
    pub updated_us: u64,
    /// The last rejection's text
    pub reject: Option<String>,
    /// A cancel was sent from this window
    pub cancel_sent: bool,
}

impl OrderView {
    /// Whether the order can still change.
    pub fn is_open(&self) -> bool {
        !self.status.is_terminal()
    }
}

/// The account at `now_us`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AccountView {
    /// The time of the snapshot (unix microseconds)
    pub now_us: u64,
    /// The Shanghai day, `YYYYMMDD`
    pub day: u32,
    /// Whether the day is a trading day
    pub trading_day: bool,
    /// CNY cash plus the market value of the CNY positions; `None` before the cash is known
    pub equity: Option<Amount>,
    /// CNY cash; `None` before it is known
    pub cash: Option<Amount>,
    /// The account's PnL of the day
    pub day_pnl: Option<Amount>,
    /// Every A-share position held
    pub holdings: Vec<Holding>,
    /// Every A-share order of the day, finished ones too
    pub orders: Vec<OrderView>,
    /// The account also holds, or has orders in, what the program does not trade: another market or
    /// another kind of position
    pub has_fx: bool,
    /// The symbols with a target or a task
    pub restricted: BTreeMap<String, Restriction>,
    /// The latest price of each holding
    pub quotes: BTreeMap<String, Quote>,
    /// Every A-share position held at the start of the day, the ones sold out since included
    pub day_start: Vec<OpenHolding>,
}

/// Whether `today` (`YYYYMMDD`) is a trading day: by the instrument master's last answer when it
/// knows the day, else a weekday. The holidays are the server's.
pub fn is_trading_day(book: &InstrumentBook, today: u32) -> bool {
    match book.today_status(today) {
        Some(TodayStatus::NonTrading) => false,
        Some(TodayStatus::Ready | TodayStatus::Pending | TodayStatus::Failed) => true,
        Some(TodayStatus::NotStarted | TodayStatus::Unknown) | None => {
            day_date(today).is_some_and(|d| !matches!(d.weekday(), Weekday::Sat | Weekday::Sun))
        }
    }
}

impl AccountView {
    /// The account as the trading App's models hold it at `now_us`, with each order's origin from
    /// `origins`.
    pub fn of(app: &TradingApp, origins: &Origins, now_us: u64) -> AccountView {
        let day = shanghai_day(now_us).unwrap_or_default();
        let rows = app.positions.rows(&app.live, now_us, app.last_disconnect_us);
        let totals = app.positions.totals(&rows);
        let is_share = |r: &PositionRow| {
            r.market == Market::CnA && r.trade_class == TradeClass::Cash && market_symbol(&r.symbol).is_some()
        };
        let holdings: Vec<Holding> = rows
            .iter()
            .filter(|r| is_share(r) && r.qty() != 0)
            .map(|r| holding(app, r))
            .collect();
        let mut restricted: BTreeMap<String, Restriction> = BTreeMap::new();
        for r in rows.iter().filter(|r| is_share(r) && r.has_target()) {
            restricted.insert(r.symbol.clone(), Restriction::Target);
        }
        for symbol in app.tasks.symbols() {
            restricted
                .entry(symbol)
                .and_modify(|r| *r = Restriction::Both)
                .or_insert(Restriction::Task);
        }
        let other_position = rows.iter().any(|r| r.qty() != 0 && !is_share(r));
        let other_order = app
            .orders
            .rows(true)
            .iter()
            .any(|o| !o.symbol.is_empty() && !is_cna(o.market, &o.symbol));
        let orders = app
            .orders
            .rows(true)
            .into_iter()
            .filter_map(|o| order_view(o, origins))
            .collect();
        let quotes = holdings
            .iter()
            .filter_map(|h| {
                let live = app.live.get(Market::CnA, &h.symbol)?;
                Some((
                    h.symbol.clone(),
                    Quote {
                        last: live.close,
                        received_us: live.received_us,
                        usable: !live.expired(now_us) && !live.interrupted(app.last_disconnect_us),
                    },
                ))
            })
            .collect();
        let day_start = rows
            .iter()
            .filter(|r| is_share(r) && r.q_open() != 0)
            .map(|r| {
                let h = holding(app, r);
                let last = h.last.or_else(|| app.live.get(Market::CnA, &h.symbol).map(|l| l.close));
                OpenHolding {
                    symbol: h.symbol,
                    q_open: h.q_open,
                    prev_close: h.prev_close,
                    last,
                }
            })
            .collect();
        AccountView {
            now_us,
            day,
            trading_day: is_trading_day(&app.instruments, day),
            equity: totals.equity,
            cash: totals.cash,
            day_pnl: (!rows.is_empty()).then_some(totals.day.day_total),
            holdings,
            orders,
            has_fx: other_position || other_order,
            restricted,
            quotes,
            day_start,
        }
    }

    /// The holding of `symbol`.
    pub fn holding(&self, symbol: &str) -> Option<&Holding> {
        self.holdings.iter().find(|h| h.symbol == symbol)
    }

    /// The orders that can still change, and those that ended within the last `recent_us`.
    pub fn recent_orders(&self, recent_us: u64) -> impl Iterator<Item = &OrderView> {
        self.orders
            .iter()
            .filter(move |o| o.is_open() || self.now_us.saturating_sub(o.updated_us) <= recent_us)
    }
}

/// The position of a row.
fn holding(app: &TradingApp, r: &PositionRow) -> Holding {
    let sold = app.positions.sold_today(r.market, &r.symbol);
    let sellable = close_cap(Side::Sell, r.qty(), r.q_open(), sold, (0, 0)).shares;
    let snap = r.position.as_ref();
    Holding {
        symbol: r.symbol.clone(),
        name: app.instruments.name(&r.symbol).map(str::to_string),
        qty: r.qty(),
        q_open: r.q_open(),
        sellable_today: i64::try_from(sellable).unwrap_or(i64::MAX),
        avg_cost: snap.and_then(|p| p.avg_cost),
        last: r.live.price,
        prev_close: snap
            .and_then(|p| p.prev_close)
            .or_else(|| app.live.get(Market::CnA, &r.symbol).and_then(|l| l.prev_close)),
        unrealized: snap.map(|_| r.live.unrealized),
        has_target: r.has_target(),
    }
}

/// The order of a row; `None` for an order that is not an A-share's or has no side yet.
fn order_view(o: &OrderRow, origins: &Origins) -> Option<OrderView> {
    if o.symbol.is_empty() || !is_cna(o.market, &o.symbol) || market_symbol(&o.symbol).is_none() {
        return None;
    }
    Some(OrderView {
        order_id: o.order_id,
        client_ref: o.client_ref,
        symbol: o.symbol.clone(),
        side: o.side?,
        ord_type: o.ord_type,
        price: o.price,
        qty: o.qty,
        cum_qty: o.cum_qty,
        leaves_qty: o.leaves_qty,
        avg_px: o.avg_px,
        status: o.status,
        queued: o.is_queued(),
        release_at_us: o
            .release
            .and_then(|q| u64::try_from(q.release_at.timestamp_micros()).ok()),
        origin: origins.origin_of(o.order_id, o.client_ref),
        updated_us: o.updated_us,
        reject: o.last_reject.as_ref().map(|r| r.text.clone()),
        cancel_sent: o.cancel_sent_us.is_some(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_client::{DayStatus, InstrumentsPage, InstrumentsResult};
    use kunlun_trading_app::model::instruments::InstrumentFetch;

    /// A book that was told by the server that its newest day is `latest`.
    fn book(latest: Option<(u32, DayStatus)>, today: u32) -> InstrumentBook {
        let mut book = InstrumentBook::default();
        if let Some((day, status)) = latest {
            let head = InstrumentsPage {
                request_id: 1,
                result: InstrumentsResult::NotFound.as_u8(),
                reject_code: 0,
                market: 2,
                trading_day: 0,
                rev: 0,
                phase: 0,
                total: 0,
                latest_day: day,
                latest_status: status.as_u8(),
                published_us: 0,
                px_scale: 2,
                items: Vec::new(),
                next_cursor: String::new(),
                has_more: false,
            };
            book.apply(Ok(InstrumentFetch { head, set: None }), today);
        }
        book
    }

    #[test]
    fn is_trading_day_follows_the_instrument_master_then_the_weekday() {
        // Without an answer the weekday decides: a Monday trades, a Saturday and a Sunday do not.
        let none = book(None, 0);
        assert!(is_trading_day(&none, 20_261_207));
        assert!(!is_trading_day(&none, 20_261_212));
        assert!(!is_trading_day(&none, 20_261_213));
        assert!(!is_trading_day(&none, 0));
        // The server says today does not trade: a weekday is no trading day then.
        let holiday = book(Some((20_261_207, DayStatus::NonTrading)), 20_261_207);
        assert!(!is_trading_day(&holiday, 20_261_207));
        // It says today trades, whatever the weekday says.
        for status in [DayStatus::Ready, DayStatus::Pending, DayStatus::Failed] {
            let trading = book(Some((20_261_212, status)), 20_261_212);
            assert!(is_trading_day(&trading, 20_261_212), "{status:?}");
        }
        // Its newest day is an earlier one: the master says nothing about today yet.
        let early = book(Some((20_261_204, DayStatus::Ready)), 20_261_207);
        assert!(is_trading_day(&early, 20_261_207));
        assert!(!is_trading_day(&early, 20_261_212));
    }
}
