//! Command parser shared by the REPL and `--script`.
//!
//! ```text
//! buy  <symbol> <qty> <price|mkt> [market=fx|cna|auto] [tif=day|ioc|fok]
//! sell <symbol> <qty> <price|mkt> [market=...] [tif=...]
//! cancel  <order_id>
//! replace <order_id> px=<new price> | qty=<new quantity>
//! query orders | query order <order_id> | query since-seq <reply_seq> | query since-us <Unix microseconds>
//! query positions | query pnl | query order-pnls [order_id] | query targets | query cash
//! positions | pnl | order-pnls [order_id] | targets | cash
//!                                               the same five queries (position service)
//! query plan | plan                             the account's risk plan: the day's limit per currency,
//!                                               the inventory levels per symbol (account service)
//! query tasks | tasks                           the account's tasks: goals, deadline, status and the
//!                                               newest daily judgement of each (account service)
//! target set <symbol> buy|sell <amount> [note ...]
//!                                               set the A-share symbol's target: the amount to trade
//!                                               on the target day, in yuan with at most two decimals
//! target clear <symbol> [note ...]              clear the symbol's target
//! md sub <symbol> [symbol ...]                  subscribe A-share market data (latest bars)
//! md unsub <symbol> [symbol ...] | md unsub all unsubscribe
//! md replace <symbol> [symbol ...]              make these symbols the whole subscription
//! md list                                       the symbols asked for and the ones the gateway confirmed
//! bars <symbol> from=<time> to=<time> [period=5m] [limit=N] [pages=N] [partial] [--utc]
//!                           5-minute bars of the range, page by page; times are Shanghai time
//!                           (`"2026-11-02 09:30"`, quoted because of the space, or `2026-11-02T09:30`)
//!                           unless --utc
//! instruments [<code or prefix>] [day=YYYYMMDD] [all]
//!                           the daily A-share instrument master: read whole, then its head and the
//!                           rows whose code starts with the prefix (every row with `all`)
//! ping                      send a heartbeat
//! wait <ms>                 wait while printing downstream messages
//! expect <kind> [count=N] [timeout=ms]
//!                           wait for N downstream messages of this kind since the prior expect; fail on timeout
//!                           kind: login | exec | dup | status | reject | query | notify | md | md-result | md-notice | bars
//! status | help | quit
//! ```
//!
//! Text after `#` is a comment; blank lines are ignored. Double quotes keep spaces inside one
//! argument (`from="2026-11-02 09:30"`).
//!
//! `positions` asks for the positions with the round of each track and its drawdown (query kind 5,
//! argument 3), `pnl` for the account's PnL with the account's drawdown (query kind 6, argument 1);
//! a server that predates them answers with the positions alone and the PnL alone. Both read the
//! account's cash first (query kind 9, not printed): its deposits are the denominators of the max
//! drawdown percentages.
//!
//! The server assigns every ClOrdID (FIX tag 11); cancels and replaces name the original order
//! by its `order_id`. Each sent request prints its `client_ref` (`ref=`), which the server
//! echoes in the `STATUS` or `REJECT` that answers it. Outside a market's trading hours the
//! account service may keep a day limit order and send it before the next session: its
//! `STATUS` is marked `[QUEUED until …]`, and the statuses that follow (`ref=0`) say whether it
//! was sent (`39=0`), canceled or expired in the queue, or rejected when it was sent.
//!
//! Market-data subscriptions belong to the connection; the SDK subscribes the symbols asked for
//! again after a reconnect.
//!
//! `target set` and `target clear` first read the targets (query kind 8) and send the change
//! based on the symbol's current version (`base_rev` = the `rev` of its row, 0 without a row).
//! Everything after the amount (after the symbol for `clear`) is the note, at most 64 bytes. The
//! answer prints like a `targets` answer with the one row: the target after the change, or with
//! status 5013 the current target that another connection set meanwhile.

use std::str::FromStr;
use std::time::Duration;

use kunlun_client::{
    parse_market_time, Amount, NaiveDateTime, TargetAction, DEFAULT_MAX_BAR_PAGES, MAX_TARGET_NOTE_LEN,
};

use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::{OrdType, Side, TimeInForce};
use kunlun_common::wire::client::MarketItem;
use kunlun_common::wire::client::QueryKind;
use kunlun_common::wire::ReplaceChange;

/// Command help text.
pub const HELP: &str = "\
Commands:
  buy  <symbol> <qty> <price|mkt> [market=fx|cna|auto] [tif=day|ioc|fok]
  sell <symbol> <qty> <price|mkt> [market=...] [tif=...]
       e.g. buy EURUSD 100000 1.08345 market=fx
            sell 600519 100 mkt tif=ioc
  cancel  <order_id>
  replace <order_id> px=<new price> | qty=<new quantity>
       the server assigns ClOrdIDs; each request prints ref=<client_ref>, echoed by its STATUS or REJECT
       outside trading hours a day limit order may wait in the account service: its STATUS shows
       [QUEUED until <time> (day <trading day>)]; later statuses of it carry ref=0
  query orders | query order <order_id> | query since-seq <n> | query since-us <n>
  query positions             positions of the account with their established cost (avg_cost), the
                              liquidation cost of the running round (lc), the day it started (since)
                              and of a round that ended today (ended_lc); under each, the round's max
                              drawdown (mdd, mdd_pct of the deposits), recovery factor (rf), start day
                              (dd_since), high (peak), start (base) and the max drawdown of a round
                              that ended today (ended_mdd) (also: positions)
  query pnl                   account PnL per market and currency with the account's max drawdown,
                              recovery factor and start day (also: pnl)
  query order-pnls [order_id] order PnL, all of today or one order (also: order-pnls [order_id])
  query targets               targets per symbol: target day, side, amount, rev, the day's buys and
                              sells, progress (also: targets)
  query cash                  cash per currency (also: cash)
  query plan                  the risk plan: risk day, the limit per currency (used, remaining), the
                              inventory levels per symbol (what may still be bought and sold) (also: plan)
  query tasks                 the tasks: goals, deadline, status and the newest daily judgement of
                              each task of the account (also: tasks)
  target set <symbol> buy|sell <amount> [note ...]
                              set the symbol's target; amount in yuan, at most two decimals,
                              e.g. target set 600519 buy 3000000 first leg
  target clear <symbol> [note ...]
                              clear the symbol's target; both read the targets first and send the
                              change based on the symbol's current rev (5013: changed meanwhile)
  md sub <symbol> [symbol ...]      subscribe A-share market data (the latest 5-minute bar)
  md unsub <symbol> [...] | all     unsubscribe some symbols or every symbol
  md replace <symbol> [symbol ...]  make these symbols the whole subscription
  md list                           symbols asked for and symbols the gateway confirmed
  bars <symbol> from=<time> to=<time> [period=5m] [limit=N] [pages=N] [partial] [--utc]
       5-minute bars of the range, page by page (bars wholly inside it); times in Shanghai time
       unless --utc, e.g. bars 600519 from=\"2026-11-02 09:30\" to=\"2026-11-02 15:00\"
  instruments [<code or prefix>] [day=YYYYMMDD] [all]
       the daily A-share instrument master (default: the newest ready day): its day, revision and
       whether today's is ready, then the rows whose code starts with the prefix (all: every row)
  ping                        send heartbeat
  wait <ms>                   wait while printing downstream messages
  expect <login|exec|dup|status|reject|query|notify|md|md-result|md-notice|bars> [count=N] [timeout=ms]
  status | help | quit";

/// Downstream event kind used by `expect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EventKind {
    /// Login response.
    Login,
    /// Execution report, excluding duplicates.
    Exec,
    /// Duplicate report identified by (49, 56, 34).
    Dup,
    /// Order status.
    Status,
    /// Rejection.
    Reject,
    /// Query response.
    Query,
    /// Notification.
    Notify,
    /// Heartbeat.
    Heartbeat,
    /// Market data (the latest bar of a symbol).
    Md,
    /// Answer to a market-data request.
    MdResult,
    /// Market-data notice.
    MdNotice,
    /// A page of bars.
    Bars,
}

impl EventKind {
    /// All countable event kinds.
    pub const ALL: [EventKind; 12] = [
        EventKind::Login,
        EventKind::Exec,
        EventKind::Dup,
        EventKind::Status,
        EventKind::Reject,
        EventKind::Query,
        EventKind::Notify,
        EventKind::Heartbeat,
        EventKind::Md,
        EventKind::MdResult,
        EventKind::MdNotice,
        EventKind::Bars,
    ];

    /// Index in the event count array.
    pub fn index(self) -> usize {
        self as usize
    }

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "login" => EventKind::Login,
            "exec" | "er" => EventKind::Exec,
            "dup" => EventKind::Dup,
            "status" => EventKind::Status,
            "reject" => EventKind::Reject,
            "query" => EventKind::Query,
            "notify" => EventKind::Notify,
            "heartbeat" | "hb" => EventKind::Heartbeat,
            "md" => EventKind::Md,
            "md-result" => EventKind::MdResult,
            "md-notice" => EventKind::MdNotice,
            "bars" => EventKind::Bars,
            _ => {
                return None;
            }
        })
    }
}

/// New order arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderArgs {
    /// Buy or sell side.
    pub side: Side,
    /// Instrument symbol.
    pub symbol: String,
    /// Order quantity.
    pub qty: u64,
    /// Limit price; `None` indicates a market order.
    pub price: Option<Price>,
    /// Market; `None` lets the order flow detect it.
    pub market: Option<Market>,
    /// Time in force.
    pub tif: TimeInForce,
}

impl OrderArgs {
    /// Order type.
    pub fn ord_type(&self) -> OrdType {
        if self.price.is_some() {
            OrdType::Limit
        } else {
            OrdType::Market
        }
    }
}

/// Market-data command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MdCommand {
    /// Subscribe these symbols.
    Sub(Vec<MarketItem>),
    /// Unsubscribe these symbols.
    Unsub(Vec<MarketItem>),
    /// Unsubscribe every symbol.
    UnsubAll,
    /// Make these symbols the whole subscription.
    Replace(Vec<MarketItem>),
    /// Print the subscriptions.
    List,
}

/// Bar command: one symbol's bars over a range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarsArgs {
    /// A-share symbol.
    pub symbol: String,
    /// Start of the range (UTC microseconds).
    pub from_us: i64,
    /// End of the range (UTC microseconds).
    pub to_us: i64,
    /// Bar period in seconds.
    pub period_s: u32,
    /// Bars per page; 0 lets the gateway choose.
    pub limit: u16,
    /// Most pages to read.
    pub max_pages: usize,
    /// Also the bar still forming.
    pub partial: bool,
    /// Times given and printed in UTC instead of Shanghai time.
    pub utc: bool,
}

/// Instrument master command: read a day whole and print its head and some rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstrumentsArgs {
    /// Rows whose code starts with this are printed; empty for none (or every row with `all`).
    pub prefix: String,
    /// Trading day `YYYYMMDD`; 0 for the newest ready day.
    pub day: u32,
    /// Print every row.
    pub all: bool,
}

/// Target command: set or clear the target of one A-share symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetArgs {
    /// A-share symbol.
    pub symbol: String,
    /// Set (side and amount in fen) or clear.
    pub action: TargetAction,
    /// Note; empty for none.
    pub note: String,
}

/// Parsed command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// New order.
    Order(OrderArgs),
    /// Cancel order.
    Cancel {
        /// `order_id` of the original order.
        order_id: u64,
    },
    /// Replace order.
    Replace {
        /// `order_id` of the original order.
        order_id: u64,
        /// New price or quantity.
        change: ReplaceChange,
    },
    /// Query.
    Query(QueryKind),
    /// Target change.
    Target(TargetArgs),
    /// Market data.
    Md(MdCommand),
    /// Bars of a range.
    Bars(BarsArgs),
    /// The instrument master.
    Instruments(InstrumentsArgs),
    /// Heartbeat.
    Ping,
    /// Wait.
    Wait(Duration),
    /// Wait for downstream events.
    Expect {
        /// Event kind.
        kind: EventKind,
        /// Number of events.
        count: u64,
        /// Timeout.
        timeout: Duration,
    },
    /// Status.
    Status,
    /// Help.
    Help,
    /// Quit.
    Quit,
}

fn kv<'a>(args: &'a [&'a str]) -> (Vec<&'a str>, Vec<(&'a str, &'a str)>) {
    let mut pos = Vec::new();
    let mut opts = Vec::new();
    for a in args {
        match a.split_once('=') {
            Some((k, v)) => opts.push((k, v)),
            None => pos.push(*a),
        }
    }
    (pos, opts)
}

fn parse_price(s: &str) -> Result<Option<Price>, String> {
    match s.to_ascii_lowercase().as_str() {
        "mkt" | "market" | "m" => Ok(None),
        _ => {
            let p = Price::from_str(s).map_err(|e| format!("invalid price {s:?}: {e:?}"))?;
            if !p.is_positive() {
                return Err(format!("limit price must be greater than 0: {s}"));
            }
            Ok(Some(p))
        }
    }
}

fn parse_u64(name: &str, s: &str) -> Result<u64, String> {
    s.replace('_', "")
        .parse::<u64>()
        .map_err(|_| format!("{name} must be a positive integer: {s:?}"))
}

fn parse_order_id(s: &str) -> Result<u64, String> {
    match parse_u64("order_id", s)? {
        0 => Err("order_id must be greater than 0".into()),
        id => Ok(id),
    }
}

const MD_USAGE: &str = "usage: md sub <symbol> [symbol ...] | md unsub <symbol> [symbol ...] | md unsub all | md replace <symbol> [symbol ...] | md list";

fn md_items(symbols: &[&str]) -> Result<Vec<MarketItem>, String> {
    if symbols.is_empty() {
        return Err(MD_USAGE.into());
    }
    symbols
        .iter()
        .map(|s| {
            if s.contains('=') {
                Err(format!("unknown option {s}"))
            } else {
                Ok(MarketItem::new(Market::CnA, *s))
            }
        })
        .collect()
}

fn parse_md(args: &[&str]) -> Result<MdCommand, String> {
    let Some((sub, rest)) = args.split_first() else {
        return Err(MD_USAGE.into());
    };
    Ok(match (sub.to_ascii_lowercase().as_str(), rest) {
        ("sub" | "subscribe", _) => MdCommand::Sub(md_items(rest)?),
        ("unsub" | "unsubscribe", [all]) if all.eq_ignore_ascii_case("all") => MdCommand::UnsubAll,
        ("unsub" | "unsubscribe", _) => MdCommand::Unsub(md_items(rest)?),
        ("replace", _) => MdCommand::Replace(md_items(rest)?),
        ("list", []) => MdCommand::List,
        _ => {
            return Err(MD_USAGE.into());
        }
    })
}

const BARS_USAGE: &str = "usage: bars <symbol> from=<time> to=<time> [period=5m] [limit=N] [pages=N] [partial] [--utc]";

/// A time `YYYY-MM-DD HH:MM` (also `T` instead of the space, or `:00` seconds) as UTC
/// microseconds: Shanghai time, or UTC with `utc`.
pub fn parse_time(text: &str, utc: bool) -> Result<i64, String> {
    if !utc {
        return parse_market_time(kunlun_common::market::Market::CnA, text);
    }
    let t = text.trim();
    let at = [
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
    ]
    .iter()
    .find_map(|f| NaiveDateTime::parse_from_str(t, f).ok())
    .ok_or_else(|| format!("invalid time {text:?}; expected YYYY-MM-DD HH:MM"))?;
    if chrono::Timelike::second(&at) != 0 {
        return Err(format!("invalid time {text:?}; bar ranges are whole minutes"));
    }
    Ok(at.and_utc().timestamp_micros())
}

/// A bar period: seconds, or a number with `s`, `m`, `h` or `d`.
fn parse_period(s: &str) -> Result<u32, String> {
    let v = s.trim().to_ascii_lowercase();
    let (digits, factor) = match v.chars().last() {
        Some('s') => (&v[..v.len() - 1], 1),
        Some('m') => (&v[..v.len() - 1], 60),
        Some('h') => (&v[..v.len() - 1], 3_600),
        Some('d') => (&v[..v.len() - 1], 86_400),
        _ => (v.as_str(), 1),
    };
    digits
        .parse::<u32>()
        .ok()
        .and_then(|n| n.checked_mul(factor))
        .filter(|n| *n > 0)
        .ok_or_else(|| format!("invalid period {s:?}; e.g. 5m or 300"))
}

fn parse_bars(args: &[&str]) -> Result<BarsArgs, String> {
    let mut symbol = None;
    let (mut from, mut to) = (None, None);
    let mut out = BarsArgs {
        symbol: String::new(),
        from_us: 0,
        to_us: 0,
        period_s: 300,
        limit: 0,
        max_pages: DEFAULT_MAX_BAR_PAGES,
        partial: false,
        utc: false,
    };
    for a in args {
        match a.split_once('=') {
            Some(("from", v)) => from = Some(v),
            Some(("to", v)) => to = Some(v),
            Some(("period", v)) => out.period_s = parse_period(v)?,
            Some(("limit", v)) => {
                out.limit =
                    u16::try_from(parse_u64("limit", v)?).map_err(|_| "limit must be at most 65535".to_string())?
            }
            Some(("pages", v)) => {
                out.max_pages = usize::try_from(parse_u64("pages", v)?).unwrap_or(usize::MAX);
                if out.max_pages == 0 {
                    return Err("pages must be greater than 0".into());
                }
            }
            Some((k, _)) => {
                return Err(format!("unknown option {k}="));
            }
            None if a.eq_ignore_ascii_case("partial") => out.partial = true,
            None if *a == "--utc" || a.eq_ignore_ascii_case("utc") => out.utc = true,
            None if symbol.is_none() => symbol = Some(a.to_string()),
            None => {
                return Err(BARS_USAGE.into());
            }
        }
    }
    let (Some(symbol), Some(from), Some(to)) = (symbol, from, to) else {
        return Err(BARS_USAGE.into());
    };
    out.symbol = symbol;
    out.from_us = parse_time(from, out.utc)?;
    out.to_us = parse_time(to, out.utc)?;
    Ok(out)
}

const INSTRUMENTS_USAGE: &str = "usage: instruments [<code or prefix>] [day=YYYYMMDD] [all]";

fn parse_instruments(args: &[&str]) -> Result<InstrumentsArgs, String> {
    let mut out = InstrumentsArgs {
        prefix: String::new(),
        day: 0,
        all: false,
    };
    let mut prefix = None;
    for a in args {
        match a.split_once('=') {
            Some(("day", v)) => {
                let day =
                    u32::try_from(parse_u64("day", v)?).map_err(|_| format!("invalid day {v:?}; expected YYYYMMDD"))?;
                if kunlun_common::instrument::day_of_number(day).is_none() {
                    return Err(format!("invalid day {v:?}; expected YYYYMMDD"));
                }
                out.day = day;
            }
            Some((k, _)) => {
                return Err(format!("unknown option {k}="));
            }
            None if a.eq_ignore_ascii_case("all") => out.all = true,
            None if prefix.is_none() && !a.is_empty() && a.len() <= 6 && a.bytes().all(|b| b.is_ascii_digit()) => {
                prefix = Some(a.to_string())
            }
            None => {
                return Err(INSTRUMENTS_USAGE.into());
            }
        }
    }
    out.prefix = prefix.unwrap_or_default();
    Ok(out)
}

/// Split a command line into arguments at whitespace; double quotes keep spaces inside one
/// argument and are removed.
fn split_args(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut quoted, mut any) = (false, false);
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    if quoted {
        return Err("unbalanced double quote".into());
    }
    if any {
        out.push(cur);
    }
    Ok(out)
}

const POSITION_USAGE: &str = "usage: positions | pnl | order-pnls [order_id] | targets | cash";

/// Query of the position service named by `args` (`positions`, `pnl`, `order-pnls [id]`,
/// `targets`, `cash`); `None` when `args` names none of them.
fn position_query(args: &[&str]) -> Option<Result<QueryKind, String>> {
    Some(match args {
        ["positions"] => Ok(QueryKind::PositionsDrawdown),
        ["pnl"] => Ok(QueryKind::AccountPnlDrawdown),
        ["order-pnls"] => Ok(QueryKind::OrderPnls(0)),
        ["order-pnls", id] => parse_u64("order_id", id).map(QueryKind::OrderPnls),
        ["targets"] => Ok(QueryKind::Targets),
        ["cash"] => Ok(QueryKind::AccountCash),
        [first, ..] if ["positions", "pnl", "order-pnls", "targets", "cash"].contains(first) => {
            Err(POSITION_USAGE.into())
        }
        _ => {
            return None;
        }
    })
}

/// Decimal places of a target amount in yuan (fen).
const TARGET_AMOUNT_DP: u8 = 2;

const TARGET_USAGE: &str = "usage: target set <symbol> buy|sell <amount> [note ...] | target clear <symbol> [note ...]";

/// An amount in yuan with at most two decimal places (`3000000`, `1234.5`, `3_000_000`) in fen.
fn parse_yuan(s: &str) -> Result<u64, String> {
    let bad = || format!("amount must be in yuan, above 0, with at most two decimals: {s:?}");
    let amount: Amount = s.replace('_', "").parse().map_err(|_| bad())?;
    if !amount.is_positive() || !amount.is_multiple_of_unit(TARGET_AMOUNT_DP) {
        return Err(bad());
    }
    u64::try_from(amount.0 / Amount::unit(TARGET_AMOUNT_DP).0).map_err(|_| bad())
}

fn parse_target(args: &[&str]) -> Result<TargetArgs, String> {
    let (symbol, action, note) = match args {
        [sub, symbol, side, amount, note @ ..] if sub.eq_ignore_ascii_case("set") => {
            let side = match side.to_ascii_lowercase().as_str() {
                "buy" | "b" => Side::Buy,
                "sell" | "s" => Side::Sell,
                _ => {
                    return Err(format!("unknown side {side}; expected buy or sell"));
                }
            };
            (
                symbol,
                TargetAction::Set {
                    side,
                    amount_minor: parse_yuan(amount)?,
                },
                note,
            )
        }
        [sub, symbol, note @ ..] if sub.eq_ignore_ascii_case("clear") => (symbol, TargetAction::Clear, note),
        _ => {
            return Err(TARGET_USAGE.into());
        }
    };
    let note = note.join(" ");
    if note.len() > MAX_TARGET_NOTE_LEN {
        return Err(format!(
            "note is {} bytes; at most {MAX_TARGET_NOTE_LEN} are allowed",
            note.len()
        ));
    }
    Ok(TargetArgs {
        symbol: symbol.to_string(),
        action,
        note,
    })
}

fn reject_unknown(opts: &[(&str, &str)], allowed: &[&str]) -> Result<(), String> {
    for (k, _) in opts {
        if !allowed.contains(k) {
            return Err(format!("unknown option {k}="));
        }
    }
    Ok(())
}

fn parse_order(side: Side, args: &[&str]) -> Result<Command, String> {
    let (pos, opts) = kv(args);
    reject_unknown(&opts, &["market", "tif"])?;
    let [symbol, qty, price] = pos[..] else {
        return Err("usage: buy|sell <symbol> <qty> <price|mkt> [market=..] [tif=..]".into());
    };
    let qty = parse_u64("qty", qty)?;
    if qty == 0 {
        return Err("qty must be greater than 0".into());
    }
    let mut market = None;
    let mut tif = TimeInForce::Day;
    for (k, v) in &opts {
        match *k {
            "market" => {
                market = match v.to_ascii_lowercase().as_str() {
                    "auto" | "0" => None,
                    other => Some(Market::parse(other).ok_or_else(|| format!("unknown market {v}"))?),
                }
            }
            "tif" => {
                tif = match v.to_ascii_lowercase().as_str() {
                    "day" => TimeInForce::Day,
                    "ioc" => TimeInForce::Ioc,
                    "fok" => TimeInForce::Fok,
                    _ => {
                        return Err(format!("unknown tif {v}"));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(Command::Order(OrderArgs {
        side,
        symbol: symbol.to_string(),
        qty,
        price: parse_price(price)?,
        market,
        tif,
    }))
}

/// Parse one line; return `Ok(None)` for a blank line or comment.
pub fn parse_line(line: &str) -> Result<Option<Command>, String> {
    let line = match line.split_once('#') {
        Some((before, _)) => before,
        None => line,
    }
    .trim();
    if line.is_empty() {
        return Ok(None);
    }
    let owned = split_args(line)?;
    let parts: Vec<&str> = owned.iter().map(String::as_str).collect();
    let Some(first) = parts.first() else {
        return Ok(None);
    };
    let (cmd, args) = (first.to_ascii_lowercase(), &parts[1..]);
    let c = match cmd.as_str() {
        "buy" | "b" => parse_order(Side::Buy, args)?,
        "sell" | "s" => parse_order(Side::Sell, args)?,
        "cancel" | "c" => {
            let (pos, opts) = kv(args);
            reject_unknown(&opts, &[])?;
            let [target] = pos[..] else {
                return Err("usage: cancel <order_id>".into());
            };
            Command::Cancel {
                order_id: parse_order_id(target)?,
            }
        }
        "replace" | "r" => {
            let (pos, opts) = kv(args);
            reject_unknown(&opts, &["px", "price", "qty"])?;
            let [target] = pos[..] else {
                return Err("usage: replace <order_id> px=<new price>|qty=<new quantity>".into());
            };
            let px = opts.iter().find(|(k, _)| *k == "px" || *k == "price");
            let qty = opts.iter().find(|(k, _)| *k == "qty");
            let change = match (px, qty) {
                (Some((_, p)), None) => {
                    ReplaceChange::Price(parse_price(p)?.ok_or("new price must not be a market price")?)
                }
                (None, Some((_, q))) => ReplaceChange::Qty(parse_u64("qty", q)?),
                _ => {
                    return Err("replace requires exactly one of px= or qty=".into());
                }
            };
            Command::Replace {
                order_id: parse_order_id(target)?,
                change,
            }
        }
        "query" | "q" => {
            if let Some(kind) = position_query(args) {
                return Ok(Some(Command::Query(kind?)));
            }
            let kind = match args {
                ["orders"] => QueryKind::Orders,
                ["order", id] => QueryKind::Order(parse_u64("order_id", id)?),
                ["since-seq", n] => QueryKind::RepliesSinceSeq(parse_u64("reply_seq", n)?),
                ["since-us", n] => QueryKind::RepliesSinceUs(parse_u64("us", n)?),
                ["plan"] => QueryKind::RiskPlan,
                ["tasks"] => QueryKind::Tasks,
                _ => {
                    return Err("usage: query orders | order <id> | since-seq <n> | since-us <n> | positions | pnl | order-pnls [id] | targets | cash | plan | tasks".into());
                }
            };
            Command::Query(kind)
        }
        "positions" | "pnl" | "order-pnls" | "targets" | "cash" => {
            let mut all = vec![cmd.as_str()];
            all.extend_from_slice(args);
            match position_query(&all) {
                Some(kind) => Command::Query(kind?),
                None => {
                    return Err(POSITION_USAGE.into());
                }
            }
        }
        "plan" => {
            if !args.is_empty() {
                return Err("usage: plan".into());
            }
            Command::Query(QueryKind::RiskPlan)
        }
        "tasks" => {
            if !args.is_empty() {
                return Err("usage: tasks".into());
            }
            Command::Query(QueryKind::Tasks)
        }
        "target" => Command::Target(parse_target(args)?),
        "md" => Command::Md(parse_md(args)?),
        "bars" => Command::Bars(parse_bars(args)?),
        "instruments" | "instrument" => Command::Instruments(parse_instruments(args)?),
        "ping" => Command::Ping,
        "wait" | "sleep" => {
            let [ms] = args[..] else {
                return Err("usage: wait <ms>".into());
            };
            Command::Wait(Duration::from_millis(parse_u64("ms", ms)?))
        }
        "expect" => {
            let (pos, opts) = kv(args);
            reject_unknown(&opts, &["count", "timeout"])?;
            let [kind] = pos[..] else {
                return Err("usage: expect <kind> [count=N] [timeout=ms]".into());
            };
            let kind = EventKind::parse(&kind.to_ascii_lowercase()).ok_or_else(|| format!("unknown kind {kind}"))?;
            let mut count = 1;
            let mut timeout = Duration::from_secs(5);
            for (k, v) in &opts {
                match *k {
                    "count" => {
                        count = parse_u64("count", v)?;
                    }
                    "timeout" => {
                        timeout = Duration::from_millis(parse_u64("timeout", v)?);
                    }
                    _ => {}
                }
            }
            Command::Expect { kind, count, timeout }
        }
        "status" => Command::Status,
        "help" | "h" | "?" => Command::Help,
        "quit" | "exit" | "q!" => Command::Quit,
        other => {
            return Err(format!("unknown command: {other} (type help for commands)"));
        }
    };
    Ok(Some(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_orders() {
        let c = parse_line("buy EURUSD 100000 1.08345 market=fx").unwrap().unwrap();
        match c {
            Command::Order(o) => {
                assert_eq!(o.side, Side::Buy);
                assert_eq!(o.symbol, "EURUSD");
                assert_eq!(o.qty, 100_000);
                assert_eq!(o.price, Some(Price::new(108345, 5).unwrap()));
                assert_eq!(o.market, Some(Market::Fx));
                assert_eq!(o.tif, TimeInForce::Day);
                assert_eq!(o.ord_type(), OrdType::Limit);
            }
            other => panic!("{other:?}"),
        }
        let c = parse_line("sell 600519 100 mkt tif=ioc").unwrap().unwrap();
        match c {
            Command::Order(o) => {
                assert_eq!(o.price, None);
                assert_eq!(o.ord_type(), OrdType::Market);
                assert_eq!(o.tif, TimeInForce::Ioc);
                assert_eq!(o.market, None);
            }
            other => panic!("{other:?}"),
        }
        assert!(parse_line("buy EURUSD 0 1.1").is_err());
        assert!(parse_line("buy EURUSD 10 -1").is_err());
        assert!(parse_line("buy EURUSD 10").is_err());
        assert!(parse_line("buy EURUSD 10 1.1 foo=1").is_err());
        let err = parse_line("buy EURUSD 10 1.1 cl=A1").unwrap_err();
        assert_eq!(err, "unknown option cl=", "the server assigns ClOrdIDs");
    }

    #[test]
    fn parses_cancel_replace_query() {
        assert_eq!(
            parse_line("cancel 42").unwrap().unwrap(),
            Command::Cancel { order_id: 42 }
        );
        assert_eq!(
            parse_line("replace 42 qty=500").unwrap().unwrap(),
            Command::Replace {
                order_id: 42,
                change: ReplaceChange::Qty(500)
            }
        );
        assert_eq!(
            parse_line("replace 42 px=1.2").unwrap().unwrap(),
            Command::Replace {
                order_id: 42,
                change: ReplaceChange::Price(Price::new(12, 1).unwrap())
            }
        );
        assert!(parse_line("replace 42").is_err());
        assert!(parse_line("replace 42 px=1 qty=2").is_err());
        // Orders are named by order_id only, and ClOrdIDs cannot be chosen.
        assert!(parse_line("cancel 0").is_err());
        assert!(parse_line("cancel NAbCdEfGhIjK").is_err());
        assert!(parse_line("cancel 42 cl=X").is_err());
        assert!(parse_line("replace 42 qty=5 cl=X").is_err());
        assert_eq!(
            parse_line("query orders").unwrap().unwrap(),
            Command::Query(QueryKind::Orders)
        );
        assert_eq!(
            parse_line("query since-seq 7").unwrap().unwrap(),
            Command::Query(QueryKind::RepliesSinceSeq(7))
        );
    }

    #[test]
    fn parses_position_queries() {
        for (line, kind) in [
            ("query positions", QueryKind::PositionsDrawdown),
            ("positions", QueryKind::PositionsDrawdown),
            ("q pnl", QueryKind::AccountPnlDrawdown),
            ("PNL", QueryKind::AccountPnlDrawdown),
            ("query order-pnls", QueryKind::OrderPnls(0)),
            ("order-pnls", QueryKind::OrderPnls(0)),
            ("query order-pnls 9002", QueryKind::OrderPnls(9002)),
            ("order-pnls 9_002 # one order", QueryKind::OrderPnls(9002)),
            ("query targets", QueryKind::Targets),
            ("targets", QueryKind::Targets),
            ("q cash", QueryKind::AccountCash),
            ("CASH", QueryKind::AccountCash),
        ] {
            assert_eq!(parse_line(line).unwrap().unwrap(), Command::Query(kind), "{line}");
        }
        for bad in [
            "positions 1",
            "pnl x",
            "order-pnls x",
            "order-pnls 1 2",
            "query pnl 1",
            "targets 600519",
            "cash CNY",
            "query cash 1",
        ] {
            assert!(parse_line(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn parses_the_risk_plan_query() {
        for line in ["query plan", "q plan", "plan", "PLAN # the risk plan", "  plan  "] {
            assert_eq!(
                parse_line(line).unwrap().unwrap(),
                Command::Query(QueryKind::RiskPlan),
                "{line}"
            );
        }
        for bad in ["plan 600519", "query plan cna", "query plans"] {
            assert!(parse_line(bad).is_err(), "{bad}");
        }
        assert!(HELP.contains("query plan"));
    }

    #[test]
    fn parses_the_tasks_query() {
        for line in ["query tasks", "q tasks", "tasks", "TASKS # the tasks", "  tasks  "] {
            assert_eq!(
                parse_line(line).unwrap().unwrap(),
                Command::Query(QueryKind::Tasks),
                "{line}"
            );
        }
        for bad in ["tasks 12", "query tasks 12", "query task"] {
            assert!(parse_line(bad).is_err(), "{bad}");
        }
        assert!(HELP.contains("query tasks"));
    }

    #[test]
    fn parses_target_commands() {
        let target = |symbol: &str, action, note: &str| {
            Command::Target(TargetArgs {
                symbol: symbol.into(),
                action,
                note: note.into(),
            })
        };
        let buy = |amount_minor| TargetAction::Set {
            side: Side::Buy,
            amount_minor,
        };
        for (line, want) in [
            (
                "target set 600519 buy 3000000 分三天建仓",
                target("600519", buy(300_000_000), "分三天建仓"),
            ),
            (
                "target set 600519 buy 3_000_000",
                target("600519", buy(300_000_000), ""),
            ),
            (
                "TARGET SET 000001 SELL 1234.5 first leg # comment",
                target(
                    "000001",
                    TargetAction::Set {
                        side: Side::Sell,
                        amount_minor: 123_450,
                    },
                    "first leg",
                ),
            ),
            (
                "target set 600519 b 0.01 \"two  spaces\"",
                target("600519", buy(1), "two  spaces"),
            ),
            ("target clear 600519", target("600519", TargetAction::Clear, "")),
            (
                "target clear 600519 done for today",
                target("600519", TargetAction::Clear, "done for today"),
            ),
        ] {
            assert_eq!(parse_line(line).unwrap().unwrap(), want, "{line}");
        }
        let long = format!("target set 600519 buy 1 {}", "n".repeat(MAX_TARGET_NOTE_LEN + 1));
        assert_eq!(
            parse_line(&long).unwrap_err(),
            "note is 65 bytes; at most 64 are allowed"
        );
        for bad in [
            "target",
            "target set",
            "target set 600519",
            "target set 600519 buy",
            "target set 600519 hold 100",
            "target set 600519 buy 0",
            "target set 600519 buy -5",
            "target set 600519 buy 1.234",
            "target set 600519 buy 1e6",
            "target set 600519 buy 99999999999999999999",
            "target clear",
            "target frob 600519",
        ] {
            assert!(parse_line(bad).is_err(), "{bad}");
        }
        assert_eq!(parse_yuan("1.20"), Ok(120), "a trailing zero is not a third decimal");
    }

    #[test]
    fn parses_market_data_commands() {
        let cna = |s: &str| MarketItem::new(Market::CnA, s);
        assert_eq!(
            parse_line("md sub 600519 000001").unwrap().unwrap(),
            Command::Md(MdCommand::Sub(vec![cna("600519"), cna("000001")]))
        );
        assert_eq!(
            parse_line("MD unsub 600519").unwrap().unwrap(),
            Command::Md(MdCommand::Unsub(vec![cna("600519")]))
        );
        assert_eq!(
            parse_line("md unsub all").unwrap().unwrap(),
            Command::Md(MdCommand::UnsubAll)
        );
        assert_eq!(
            parse_line("md replace 000001").unwrap().unwrap(),
            Command::Md(MdCommand::Replace(vec![cna("000001")]))
        );
        assert_eq!(
            parse_line("md list # what is subscribed").unwrap().unwrap(),
            Command::Md(MdCommand::List)
        );
        for bad in [
            "md",
            "md sub",
            "md unsub",
            "md list 1",
            "md frob 1",
            "md sub 600519 market=fx",
        ] {
            assert!(parse_line(bad).is_err(), "{bad}");
        }
        assert_eq!(
            parse_line("expect md-result timeout=100").unwrap().unwrap(),
            Command::Expect {
                kind: EventKind::MdResult,
                count: 1,
                timeout: Duration::from_millis(100)
            }
        );
        assert!(matches!(
            parse_line("expect md").unwrap().unwrap(),
            Command::Expect {
                kind: EventKind::Md,
                ..
            }
        ));
        assert!(matches!(
            parse_line("expect md-notice").unwrap().unwrap(),
            Command::Expect {
                kind: EventKind::MdNotice,
                ..
            }
        ));
    }

    #[test]
    fn parses_bar_commands() {
        // 2026-11-02 09:30 and 15:00 Shanghai.
        const OPEN: i64 = 1_793_583_000_000_000;
        const CLOSE: i64 = 1_793_602_800_000_000;
        let c = parse_line("bars 600519 from=\"2026-11-02 09:30\" to=\"2026-11-02 15:00\"")
            .unwrap()
            .unwrap();
        assert_eq!(
            c,
            Command::Bars(BarsArgs {
                symbol: "600519".into(),
                from_us: OPEN,
                to_us: CLOSE,
                period_s: 300,
                limit: 0,
                max_pages: DEFAULT_MAX_BAR_PAGES,
                partial: false,
                utc: false
            })
        );
        let c = parse_line("BARS 000001 from=2026-11-02T09:30 to=2026-11-02T15:00:00 period=1m limit=20 pages=3 partial # 1-minute bars do not exist").unwrap().unwrap();
        match c {
            Command::Bars(b) => assert_eq!(
                (
                    b.symbol.as_str(),
                    b.from_us,
                    b.to_us,
                    b.period_s,
                    b.limit,
                    b.max_pages,
                    b.partial
                ),
                ("000001", OPEN, CLOSE, 60, 20, 3, true)
            ),
            other => panic!("{other:?}"),
        }
        match parse_line("bars 600519 from=\"2026-11-02 01:30\" to=\"2026-11-02 07:00\" --utc")
            .unwrap()
            .unwrap()
        {
            Command::Bars(b) => assert_eq!(
                (b.from_us, b.to_us, b.utc),
                (OPEN, CLOSE, true),
                "the same range in UTC"
            ),
            other => panic!("{other:?}"),
        }
        for (period, s) in [("5m", 300), ("300", 300), ("300s", 300), ("1h", 3_600), ("1d", 86_400)] {
            assert_eq!(parse_period(period), Ok(s));
        }
        for bad in [
            "bars",
            "bars 600519",
            "bars 600519 from=\"2026-11-02 09:30\"",
            "bars 600519 from=2026-11-02T09:30 to=2026-11-02T15:00 foo=1",
            "bars 600519 from=2026-11-02T09:30:15 to=2026-11-02T15:00",
            "bars 600519 from=09:30 to=15:00",
            "bars 600519 from=2026-11-02T09:30 to=2026-11-02T15:00 period=0",
            "bars 600519 from=2026-11-02T09:30 to=2026-11-02T15:00 pages=0",
            "bars 600519 000001 from=2026-11-02T09:30 to=2026-11-02T15:00",
            "bars 600519 from=\"2026-11-02 09:30 to=2026-11-02T15:00",
        ] {
            assert!(parse_line(bad).is_err(), "{bad}");
        }
        assert!(matches!(
            parse_line("expect bars count=2").unwrap().unwrap(),
            Command::Expect {
                kind: EventKind::Bars,
                count: 2,
                ..
            }
        ));
        assert_eq!(split_args("a  \"b c\" d=\"e f\"").unwrap(), ["a", "b c", "d=e f"]);
        assert_eq!(
            split_args("x \"\"").unwrap(),
            ["x", ""],
            "an empty quoted argument stays"
        );
    }

    #[test]
    fn parses_script_helpers() {
        assert_eq!(parse_line("  # comment").unwrap(), None);
        assert_eq!(parse_line("").unwrap(), None);
        assert_eq!(
            parse_line("wait 250 # x").unwrap().unwrap(),
            Command::Wait(Duration::from_millis(250))
        );
        assert_eq!(
            parse_line("expect exec count=2 timeout=100").unwrap().unwrap(),
            Command::Expect {
                kind: EventKind::Exec,
                count: 2,
                timeout: Duration::from_millis(100)
            }
        );
        assert!(parse_line("expect nothing").is_err());
        assert!(parse_line("frobnicate").is_err());
    }

    #[test]
    fn parses_instrument_commands() {
        let args = |line: &str| match parse_line(line).unwrap().unwrap() {
            Command::Instruments(a) => a,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            args("instruments"),
            InstrumentsArgs {
                prefix: String::new(),
                day: 0,
                all: false
            }
        );
        assert_eq!(
            args("instruments 600519"),
            InstrumentsArgs {
                prefix: "600519".into(),
                day: 0,
                all: false
            }
        );
        assert_eq!(
            args("INSTRUMENTS 688 day=20261112"),
            InstrumentsArgs {
                prefix: "688".into(),
                day: 20261112,
                all: false
            }
        );
        assert_eq!(
            args("instrument all"),
            InstrumentsArgs {
                prefix: String::new(),
                day: 0,
                all: true
            }
        );
        for bad in [
            "instruments 600519 000001",
            "instruments abc",
            "instruments 6005190",
            "instruments day=20261340",
            "instruments day=x",
            "instruments foo=1",
        ] {
            assert!(parse_line(bad).is_err(), "{bad}");
        }
    }
}
