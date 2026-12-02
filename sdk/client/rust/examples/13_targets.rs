//! Read the account's cash and targets, set a buy target for one symbol, read it again, and
//! clear it.
//!
//! The position service keeps at most one target per symbol: a side and an amount to trade on
//! one trading day (the current one before the market's close, the next trading day after it),
//! measured against that day's buy and sell totals. A target ends at the day rollover. Every
//! change names the version it is based on (`base_rev`: the `rev` of the symbol's row as last
//! read, 0 for a symbol without a row); a change based on an older version is refused with
//! status 5013, and the answer carries the current row. Targets exist for A-shares only; amounts
//! travel in fen.
//!
//! Progress is the day's traded amount signed by the target's side (bought − sold for a buy
//! target, sold − bought for a sell target) over the target amount; only fills count.
//!
//! ```text
//! KUNLUN_PASSWORD=... cargo run -p kunlun-client --example 13_targets -- \
//!     --addr 127.0.0.1:8888 --ca ca.pem --account A0010000001 [--symbol 600519] [--amount 3000000]
//! ```

mod support;

use std::process::ExitCode;

use kunlun_client::i18n::describe_reject_code;
use kunlun_client::{Client, Describe, Lang, Market, QueryKind, QueryResult, Side, TargetRequest, TargetSnapshot};

/// The answer when it is one, otherwise the reason printed.
fn answered(what: &str, r: Result<QueryResult, kunlun_client::ClientError>) -> Option<QueryResult> {
    match r {
        Ok(r) if r.is_ok() => Some(r),
        Ok(r) => {
            println!(
                "{what}: {} (code {})",
                describe_reject_code(r.status, Lang::En),
                r.status
            );
            None
        }
        Err(e) => {
            support::print_error(what, &e);
            None
        }
    }
}

/// Progress of the row's target in basis points, rounded half away from zero; `None` without a
/// target.
fn progress_bp(t: &TargetSnapshot) -> Option<i128> {
    let side = t.side?;
    if !t.amount.is_positive() {
        return None;
    }
    let traded = match side {
        Side::Buy => t.day_buy_amt - t.day_sell_amt,
        Side::Sell => t.day_sell_amt - t.day_buy_amt,
    };
    let num = traded.0.checked_mul(10_000)?;
    let (q, r) = (num / t.amount.0, num % t.amount.0);
    Some(if 2 * r.abs() >= t.amount.0 { q + num.signum() } else { q })
}

fn percent(bp: i128) -> String {
    format!(
        "{}{}.{:02}%",
        if bp < 0 { "-" } else { "" },
        bp.unsigned_abs() / 100,
        bp.unsigned_abs() % 100
    )
}

fn print_row(t: &TargetSnapshot) {
    let target = match t.side {
        Some(side) => format!("{} {} {}", side.describe(Lang::En), t.amount, t.ccy),
        None => "none".to_string(),
    };
    let legs = if t.legs_day == 0 {
        "the target day has not begun".to_string()
    } else {
        format!(
            "day {}: bought {} for {}, sold {} for {}",
            t.legs_day, t.day_buy_qty, t.day_buy_amt, t.day_sell_qty, t.day_sell_amt
        )
    };
    println!(
        "  {} target day {}: {target} rev={} source={} progress={} ({legs}){}",
        t.symbol,
        t.trading_day,
        t.rev,
        t.source.as_str(),
        progress_bp(t).map_or_else(|| "-".to_string(), percent),
        if t.note.is_empty() {
            String::new()
        } else {
            format!(" note={:?}", t.note)
        }
    );
}

/// The A-share row of `symbol` in a targets answer.
fn row_of<'a>(r: &'a QueryResult, symbol: &str) -> Option<&'a TargetSnapshot> {
    r.targets.iter().find(|t| t.market == Market::CnA && t.symbol == symbol)
}

/// Sends a target change and prints the outcome; returns the row after the change.
async fn change(client: &Client, what: &str, req: TargetRequest) -> Option<TargetSnapshot> {
    let r = match client.set_target(req).await {
        Ok(r) => r,
        Err(e) => {
            support::print_error(what, &e);
            return None;
        }
    };
    match (r.status, r.targets.first()) {
        (0, Some(t)) => {
            println!("{what}: applied");
            print_row(t);
            Some(t.clone())
        }
        (5013, Some(t)) => {
            // Nothing was changed: show the current target and let the user decide again.
            println!("{what}: the target was changed by another connection; the current target is");
            print_row(t);
            None
        }
        (status, _) => {
            println!("{what}: {} (code {status})", describe_reject_code(status, Lang::En));
            None
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let settings = support::Settings::from_env_or_exit(
        "13_targets",
        "  --symbol <code>  A-share symbol (default 600519)\n  --amount <n>     buy target in whole yuan (default 3000000)"
    );
    let symbol = settings.option("symbol").unwrap_or("600519").to_string();
    let Some(amount_minor) = settings.number("amount", 3_000_000).checked_mul(100) else {
        eprintln!("--amount is too large");
        return ExitCode::from(2);
    };
    let (client, _events) = match settings.builder().connect().await {
        Ok(connected) => connected,
        Err(e) => {
            support::print_error("connect failed", &e);
            return ExitCode::from(1);
        }
    };

    if let Some(r) = answered("cash", client.query(QueryKind::AccountCash).await) {
        for c in &r.cash {
            println!(
                "  {} cash={} held by orders={} margin={} recallable={}",
                c.ccy, c.cash, c.orders, c.margin, c.recallable
            );
        }
    }

    // Read the targets: the symbol's row names the version to base the change on.
    let Some(r) = answered("targets", client.query(QueryKind::Targets).await) else {
        client.close().await;
        return ExitCode::from(1);
    };
    println!("{} target row(s)", r.targets.len());
    for t in &r.targets {
        print_row(t);
    }
    let base_rev = row_of(&r, &symbol).map_or(0, |t| t.rev);

    // Set a buy target (amount in fen).
    let req = TargetRequest::set(Market::CnA, symbol.as_str(), Side::Buy, amount_minor, base_rev)
        .with_note("13_targets example");
    let Some(set) = change(&client, "set", req).await else {
        client.close().await;
        return ExitCode::from(1);
    };

    // Read it again: the same target, with the day's totals as fills arrive.
    if let Some(row) = answered("targets", client.query(QueryKind::Targets).await)
        .as_ref()
        .and_then(|r| row_of(r, &symbol))
    {
        print_row(row);
    }

    // Clear it, based on the version the set produced.
    let cleared = change(
        &client,
        "clear",
        TargetRequest::clear(Market::CnA, symbol.as_str(), set.rev),
    )
    .await;
    client.close().await;
    if cleared.is_some() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
