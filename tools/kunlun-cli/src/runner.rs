//! Command execution: the interactive REPL and `--script` batch mode.
//!
//! Batch mode runs line by line and stops with a failure on the first parse error, failed
//! send, or `expect` timeout; after the last line it waits `linger` so trailing downstream
//! messages are still printed.
//!
//! Sends go through the SDK, which validates and queues them. The `>>` echo of a send shows
//! the request's `client_ref` (`ref=`), which the `<< STATUS` or `<< REJECT` answering it
//! repeats; it is written while standard output is locked, so the answer to a send is never
//! printed before its echo.
//!
//! `bars` reads its range page by page before the next command runs: every page prints as it
//! arrives, and a closing `==` line gives the total and why the reading stopped. A page that is
//! not `ok` ends the reading but not the script; a lost connection or a timeout does.
//!
//! `instruments` reads the day's whole instrument master the same way (held to one revision,
//! started again once when a new revision is published meanwhile), then prints the rows asked for
//! and the closing `== instruments` line; a server without the master (4004) ends the reading as
//! `failed` with `reject=4004`, not the script.
//!
//! `target set` and `target clear` read the targets (query kind 8, awaited and not printed)
//! before sending: the change is based on the symbol's current `rev`. A targets query that fails
//! or answers with an error status fails the command, and nothing is sent. The answer to the
//! change is printed by the event printer as a `<< QUERY` line and counts as `query`.
//!
//! `positions` and `pnl` read the cash (query kind 9, awaited, not printed, not counted) before
//! sending: its `transfers` per currency are the denominators of the max drawdown percentages
//! (`mdd_pct=`). They are kept under the request ID of the query sent ([`PendingDeposits`]) until
//! the event printer prints its answer. A cash query that fails or answers with an error status
//! leaves `mdd_pct=-`; the positions or PnL query is sent all the same.

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use kunlun_client::{
    shanghai_day_number, BarsEnd, BarsRequest, Client, ClientError, ConnState, Market, NewOrderRequest, Price,
    QueryKind, TargetAction, TargetRequest, TargetSnapshot, DEFAULT_MAX_INSTRUMENT_PAGES,
};
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::commands::{parse_line, BarsArgs, Command, EventKind, InstrumentsArgs, MdCommand, TargetArgs, HELP};
use crate::counters::Counters;
use crate::render::{
    bar_time, bars_page, bars_result, code_text, instrument_line, instruments_summary, side_text, Deposits,
};

/// A logged-in client with the counters fed by the event printer.
pub struct Console {
    /// SDK client
    pub client: Client,
    /// Event counters
    pub counters: Arc<Counters>,
    /// Deposits read for the queries sent, taken by the event printer
    pub deposits: Arc<PendingDeposits>,
    /// Print heartbeat round trips of `ping`
    pub show_heartbeat: bool,
}

/// The account's deposits read for positions and PnL queries, by the request ID of the query, until
/// the event printer takes them to print its answer.
#[derive(Debug, Default)]
pub struct PendingDeposits(Mutex<HashMap<u32, Deposits>>);

impl PendingDeposits {
    /// Runs `send` and keeps `deposits` under the request ID it returns. The lock is held across
    /// the send, so the printer cannot look for them before they are kept.
    pub fn send_with<E>(&self, deposits: Option<Deposits>, send: impl FnOnce() -> Result<u32, E>) -> Result<u32, E> {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let request_id = send()?;
        if let Some(d) = deposits {
            kept.insert(request_id, d);
        }
        Ok(request_id)
    }

    /// The deposits kept for `request_id`, removed.
    pub fn take(&self, request_id: u32) -> Option<Deposits> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&request_id)
    }
}

/// Whether the answer to `kind` shows max drawdown percentages, so the deposits are read first.
fn needs_deposits(kind: QueryKind) -> bool {
    matches!(kind, QueryKind::PositionsDrawdown | QueryKind::AccountPnlDrawdown)
}

/// The account's deposits per currency from a cash query (kind 9), awaited and not printed;
/// `None` when the query fails or answers with an error status.
async fn read_deposits(client: &Client) -> Option<Deposits> {
    let cash = client.query(QueryKind::AccountCash).await.ok()?;
    cash.is_ok().then(|| Deposits::of(&cash.cash))
}

/// Outcome of one command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Flow {
    /// Keep going
    Continue,
    /// Stop
    Quit,
}

fn send_error(what: &str, e: ClientError) -> anyhow::Error {
    match e {
        ClientError::Closed => anyhow::anyhow!("connection closed"),
        ClientError::Wire(w) => anyhow::anyhow!("invalid {what}: {w}"),
        other => anyhow::anyhow!("{other}"),
    }
}

/// Runs `send` with standard output locked, then prints its echo line.
fn send_and_echo<T>(
    what: &str,
    send: impl FnOnce() -> Result<T, ClientError>,
    echo: impl FnOnce(&T) -> String,
) -> anyhow::Result<T> {
    let mut out = std::io::stdout().lock();
    let sent = send().map_err(|e| send_error(what, e))?;
    let _ = writeln!(out, "{}", echo(&sent));
    Ok(sent)
}

/// Executes one command.
pub async fn execute(con: &Console, cmd: Command) -> anyhow::Result<Flow> {
    let client = &con.client;
    match cmd {
        Command::Order(o) => {
            let req = NewOrderRequest {
                market: o.market,
                symbol: o.symbol.clone(),
                side: o.side,
                ord_type: o.ord_type(),
                tif: o.tif,
                price: o.price.unwrap_or(Price::ZERO),
                qty: o.qty,
            };
            send_and_echo(
                "order",
                || client.new_order(req),
                |client_ref| {
                    format!(
                        ">> NEW ref={client_ref} {} {} qty={} px={} market={} tif={}",
                        o.symbol,
                        o.side.as_fix(),
                        o.qty,
                        o.price.map(|p| p.to_string()).unwrap_or_else(|| "MKT".into()),
                        o.market.map(|m| m.as_str()).unwrap_or("auto"),
                        o.tif.as_fix()
                    )
                },
            )?;
        }
        Command::Cancel { order_id } => {
            send_and_echo(
                "cancel",
                || client.cancel(order_id),
                |client_ref| format!(">> CANCEL ref={client_ref} order_id={order_id}"),
            )?;
        }
        Command::Replace { order_id, change } => {
            send_and_echo(
                "replace",
                || client.replace(order_id, change),
                |client_ref| format!(">> REPLACE ref={client_ref} order_id={order_id} change={change:?}"),
            )?;
        }
        Command::Query(kind) => {
            let deposits = if needs_deposits(kind) {
                read_deposits(client).await
            } else {
                None
            };
            send_and_echo(
                "query",
                || con.deposits.send_with(deposits, || client.submit_query(kind)),
                |request_id| format!(">> QUERY request_id={request_id} {kind:?}"),
            )?;
        }
        Command::Target(t) => target(con, t).await?,
        Command::Md(md) => {
            let symbols = |items: &[kunlun_client::MarketItem]| {
                if items.is_empty() {
                    return "-".to_string();
                }
                items.iter().map(|i| i.symbol.as_str()).collect::<Vec<_>>().join(",")
            };
            match md {
                MdCommand::Sub(items) => {
                    send_and_echo(
                        "market-data request",
                        || client.subscribe_market(&items),
                        |id| format!(">> MD SUB request_id={id} {}", symbols(&items)),
                    )?;
                }
                MdCommand::Unsub(items) => {
                    send_and_echo(
                        "market-data request",
                        || client.unsubscribe_market(&items),
                        |id| format!(">> MD UNSUB request_id={id} {}", symbols(&items)),
                    )?;
                }
                MdCommand::UnsubAll => {
                    send_and_echo(
                        "market-data request",
                        || client.unsubscribe_market_all(),
                        |id| format!(">> MD UNSUB request_id={id} all"),
                    )?;
                }
                MdCommand::Replace(items) => {
                    send_and_echo(
                        "market-data request",
                        || client.replace_market_subscriptions(&items),
                        |id| format!(">> MD REPLACE request_id={id} {}", symbols(&items)),
                    )?;
                }
                MdCommand::List => {
                    println!(
                        "== md desired={} active={}",
                        symbols(&client.market_subscriptions()),
                        symbols(&client.market_active())
                    );
                }
            }
        }
        Command::Bars(b) => bars(con, &b).await?,
        Command::Instruments(a) => instruments(con, &a).await?,
        Command::Ping => {
            if client.state() != ConnState::LoggedIn {
                anyhow::bail!("connection closed");
            }
            let (client, counters, show) = (client.clone(), con.counters.clone(), con.show_heartbeat);
            tokio::spawn(async move {
                if let Ok(rtt) = client.ping().await {
                    if show {
                        println!("<< HEARTBEAT rtt_us={}", rtt.as_micros());
                    }
                    counters.bump(EventKind::Heartbeat);
                }
            });
        }
        Command::Wait(d) => tokio::time::sleep(d).await,
        Command::Expect { kind, count, timeout } => {
            if !con.counters.expect(kind, count, timeout).await {
                anyhow::bail!(
                    "expect {kind:?} count={count} not met within {} ms (received so far: {})",
                    timeout.as_millis(),
                    con.counters.get(kind)
                );
            }
            println!("== expect {kind:?} count={count} ok");
        }
        Command::Status => {
            let c = &con.counters;
            let counts: Vec<String> = EventKind::ALL.iter().map(|k| format!("{k:?}={}", c.get(*k))).collect();
            let session_id = client.last_login().map(|r| r.session_id).unwrap_or(0);
            println!(
                "== account={} session_id={} closed={} {}",
                client.account(),
                session_id,
                c.is_closed(),
                counts.join(" ")
            );
        }
        Command::Help => println!("{HELP}"),
        Command::Quit => {
            return Ok(Flow::Quit);
        }
    }
    Ok(Flow::Continue)
}

/// Version a change of `symbol`'s target is based on: the `rev` of its A-share row in a
/// targets answer, 0 without a row.
pub fn base_rev(rows: &[TargetSnapshot], symbol: &str) -> u32 {
    rows.iter()
        .find(|t| t.market == Market::CnA && t.symbol == symbol)
        .map_or(0, |t| t.rev)
}

/// Reads the targets for the symbol's current `rev`, then sends the change based on it.
async fn target(con: &Console, t: TargetArgs) -> anyhow::Result<()> {
    let client = &con.client;
    let current = client
        .query(QueryKind::Targets)
        .await
        .map_err(|e| send_error("targets query", e))?;
    if !current.is_ok() {
        anyhow::bail!(
            "cannot read the target of {}: the targets query answered status={}",
            t.symbol,
            code_text(current.status)
        );
    }
    let base_rev = base_rev(&current.targets, &t.symbol);
    let req = TargetRequest {
        market: Market::CnA,
        symbol: t.symbol.clone(),
        action: t.action,
        base_rev,
        note: t.note.clone(),
    };
    send_and_echo(
        "target change",
        || client.submit_target(req),
        |request_id| {
            let action = match t.action {
                TargetAction::Set { side, amount_minor } => format!(
                    "set {} {} amount={}.{:02}",
                    t.symbol,
                    side_text(side),
                    amount_minor / 100,
                    amount_minor % 100
                ),
                TargetAction::Clear => format!("clear {}", t.symbol),
            };
            let note = if t.note.is_empty() {
                String::new()
            } else {
                format!(" note={:?}", t.note)
            };
            format!(">> TARGET request_id={request_id} {action} base_rev={base_rev}{note}")
        },
    )?;
    Ok(())
}

/// Reads the bars of `b`'s range page by page, printing every page and a closing line.
async fn bars(con: &Console, b: &BarsArgs) -> anyhow::Result<()> {
    let req = BarsRequest {
        market: Market::CnA,
        symbol: b.symbol.clone(),
        period_s: b.period_s,
        from_us: b.from_us,
        to_us: b.to_us,
        cursor_us: 0,
        limit: b.limit,
        include_forming: b.partial,
    };
    println!(
        ">> BARS {} from={} to={} tz={} period_s={} limit={} pages={} partial={}",
        b.symbol,
        bar_time(b.from_us, b.utc),
        bar_time(b.to_us, b.utc),
        if b.utc { "UTC" } else { "Asia/Shanghai" },
        b.period_s,
        b.limit,
        b.max_pages,
        u8::from(b.partial)
    );
    let mut n = 0;
    let all = con
        .client
        .bars_all(&req, b.max_pages, None, |p| {
            n += 1;
            println!("{}", bars_page(p, Some(n), b.utc));
            con.counters.bump(EventKind::Bars);
        })
        .await
        .map_err(|e| send_error("bars request", e))?;
    let end = match all.end {
        BarsEnd::Complete => "complete",
        BarsEnd::Failed => "failed",
        BarsEnd::Cancelled => "cancelled",
        BarsEnd::PageLimit => "page_limit",
    };
    println!(
        "== bars {} total={} pages={} result={} end={end} next_cursor={}",
        b.symbol,
        all.bars.len(),
        all.pages,
        bars_result(all.result),
        bar_time(all.next_cursor_us, b.utc)
    );
    Ok(())
}

/// Reads the day's whole instrument master, then prints the rows `a` asks for and a closing line.
async fn instruments(con: &Console, a: &InstrumentsArgs) -> anyhow::Result<()> {
    println!(
        ">> INSTRUMENTS day={} prefix={} all={}",
        a.day,
        if a.prefix.is_empty() { "-" } else { a.prefix.as_str() },
        u8::from(a.all)
    );
    let set = con
        .client
        .instruments_all(Market::CnA, a.day, DEFAULT_MAX_INSTRUMENT_PAGES, None, |_| {})
        .await
        .map_err(|e| send_error("instruments request", e))?;
    let rows: Vec<_> = if a.all {
        set.items.iter().collect()
    } else if a.prefix.is_empty() {
        Vec::new()
    } else {
        set.with_prefix(&a.prefix).collect()
    };
    for r in &rows {
        println!("{}", instrument_line(r, set.px_scale));
    }
    let today = shanghai_day_number(chrono::Utc::now().timestamp_micros());
    println!("{}", instruments_summary(&set, rows.len(), today));
    Ok(())
}

/// Runs a script file; returns whether every line succeeded.
pub async fn run_script(con: &Console, path: &Path, linger: Duration) -> anyhow::Result<bool> {
    let text =
        std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("failed to read script {}: {e}", path.display()))?;
    Ok(run_lines(con, text.lines(), linger).await)
}

/// Runs lines one by one; returns whether every line succeeded.
pub async fn run_lines<'a, I>(con: &Console, lines: I, linger: Duration) -> bool
where
    I: IntoIterator<Item = &'a str>,
{
    for (no, line) in lines.into_iter().enumerate() {
        let cmd = match parse_line(line) {
            Ok(Some(c)) => c,
            Ok(None) => {
                continue;
            }
            Err(e) => {
                println!("!! line {}: {e}", no + 1);
                return false;
            }
        };
        match execute(con, cmd).await {
            Ok(Flow::Continue) => {}
            Ok(Flow::Quit) => {
                break;
            }
            Err(e) => {
                println!("!! line {}: {e}", no + 1);
                tokio::time::sleep(linger).await;
                return false;
            }
        }
    }
    tokio::time::sleep(linger).await;
    true
}

/// Interactive REPL; returns at the end of standard input, on `quit`, or once the client stops.
pub async fn run_repl(con: &Console) {
    println!("Type help for commands, quit to exit.");
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    loop {
        if con.counters.is_closed() {
            return;
        }
        // next_line is cancel-safe: wake up periodically to notice a stopped client
        let line = tokio::select! {
            l = lines.next_line() => l,
            _ = tokio::time::sleep(Duration::from_millis(500)) => continue,
        };
        let line = match line {
            Ok(Some(l)) => l,
            Ok(None) | Err(_) => {
                return;
            }
        };
        match parse_line(&line) {
            Ok(Some(cmd)) => match execute(con, cmd).await {
                Ok(Flow::Quit) => {
                    return;
                }
                Ok(Flow::Continue) => {}
                Err(e) => println!("!! {e}"),
            },
            Ok(None) => {}
            Err(e) => println!("!! {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use kunlun_client::{Amount, Ccy, Side, TargetSource};

    use super::*;

    fn row(market: Market, symbol: &str, side: Option<Side>, rev: u32) -> TargetSnapshot {
        TargetSnapshot {
            market,
            symbol: symbol.into(),
            ccy: Ccy::CNY,
            trading_day: 20261106,
            side,
            amount: Amount::ZERO,
            rev,
            set_us: 0,
            set_session_id: 0,
            source: TargetSource::Client,
            prev_side: None,
            prev_amount: Amount::ZERO,
            legs_day: 20261106,
            day_buy_qty: 0,
            day_buy_amt: Amount::ZERO,
            day_sell_qty: 0,
            day_sell_amt: Amount::ZERO,
            note: String::new(),
        }
    }

    #[test]
    fn a_change_is_based_on_the_rev_of_the_symbols_row() {
        let rows = [
            row(Market::CnA, "000001", None, 2),
            row(Market::CnA, "600519", Some(Side::Buy), 5),
            row(Market::Fx, "EURUSD", Some(Side::Sell), 9),
        ];
        assert_eq!(base_rev(&rows, "600519"), 5, "the active target's rev");
        assert_eq!(base_rev(&rows, "000001"), 2, "a row without a target: its rev");
        assert_eq!(base_rev(&rows, "300750"), 0, "no row");
        assert_eq!(base_rev(&rows, "EURUSD"), 0, "A-share rows only");
    }

    #[test]
    fn deposits_wait_under_the_request_id_of_the_query_sent() {
        use kunlun_client::CashSnapshot;
        let units = Amount::from_units;
        let d = Deposits::of(&[CashSnapshot {
            ccy: Ccy::CNY,
            transfers: units(1_000_000),
            flows: Amount::ZERO,
            cash: units(1_000_000),
            orders: Amount::ZERO,
            margin: Amount::ZERO,
            recallable: units(1_000_000),
        }]);
        let pending = PendingDeposits::default();
        assert_eq!(
            pending.send_with(Some(d.clone()), || Ok::<u32, ClientError>(8)).ok(),
            Some(8)
        );
        assert_eq!(pending.send_with(None, || Ok::<u32, ClientError>(9)).ok(), Some(9));
        assert!(pending
            .send_with(Some(d.clone()), || Err::<u32, _>(ClientError::Closed))
            .is_err());
        assert_eq!(pending.take(9), None, "no deposits were read for it");
        assert_eq!(pending.take(8), Some(d), "the answer to request 8 prints with them");
        assert_eq!(pending.take(8), None, "taken once");
        // Only the answers that show drawdowns read the deposits first.
        assert!(needs_deposits(QueryKind::PositionsDrawdown) && needs_deposits(QueryKind::AccountPnlDrawdown));
        for kind in [
            QueryKind::AccountCash,
            QueryKind::PositionsCosts,
            QueryKind::AccountPnl,
            QueryKind::Targets,
            QueryKind::Orders,
        ] {
            assert!(!needs_deposits(kind), "{kind:?}");
        }
    }
}
