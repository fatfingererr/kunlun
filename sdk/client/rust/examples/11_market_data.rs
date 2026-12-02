//! Subscribe to A-share market data through the gateway and print every value and notice.
//!
//! Each value is the latest 5-minute bar of a symbol: its prices, its volume in shares, whether
//! it is complete, the previous close, the market state, and the time until which it is fresh.
//! Values of one symbol replace each other on the way, so a slow reader skips intermediate ones
//! but always ends with the latest. Subscriptions belong to the connection; the SDK keeps the
//! symbols you asked for and subscribes them again after every reconnect, so this example does
//! nothing special when the gateway restarts.
//!
//! ```text
//! KUNLUN_PASSWORD=... cargo run -p kunlun-client --example 11_market_data -- \
//!     --addr 127.0.0.1:8888 --ca ca.pem --account A0010000001 --symbols 600519,000001 --seconds 600
//! ```

mod support;

use std::process::ExitCode;

use kunlun_client::i18n::{
    describe_market_notice_kind, describe_market_reject_reason, describe_market_state, describe_reject_code,
};
use kunlun_client::{Event, Lang, Market, MarketData, MarketItem};

fn print_value(d: &MarketData) {
    let prev = d.prev_close.map_or_else(|| "-".to_string(), |p| p.to_string());
    let now_us = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|t| i64::try_from(t.as_micros()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    let fresh = if now_us <= d.fresh_until_us { "fresh" } else { "stale" };
    println!(
        "{} {} bar_end_us={} O={} H={} L={} C={} vol={} {} prev_close={} {} ({fresh})",
        d.symbol,
        d.trading_day,
        d.bar_end_us,
        d.open,
        d.high,
        d.low,
        d.close,
        d.volume,
        if d.is_final { "complete" } else { "forming" },
        prev,
        describe_market_state(d.state, Lang::En)
    );
}

#[tokio::main]
async fn main() -> ExitCode {
    let settings = support::Settings::from_env_or_exit(
        "11_market_data",
        "  --symbols <list>   comma-separated A-share symbols (default 600519)\n  --seconds <n>      how long to watch (default 60)"
    );
    let symbols: Vec<MarketItem> = settings
        .option("symbols")
        .unwrap_or("600519")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| MarketItem::new(Market::CnA, s))
        .collect();
    let (client, mut events) = match settings.builder().connect().await {
        Ok(connected) => connected,
        Err(e) => {
            support::print_error("connect failed", &e);
            return ExitCode::from(1);
        }
    };
    let request_id = match client.subscribe_market(&symbols) {
        Ok(id) => id,
        Err(e) => {
            support::print_error("subscribe failed", &e);
            return ExitCode::from(1);
        }
    };
    println!("subscribe sent, request_id={request_id}");

    let run_time = tokio::time::sleep(settings.run_time(60));
    tokio::pin!(run_time);
    loop {
        tokio::select! {
            ev = events.recv() => match ev {
                Some(Event::SubscribeResult(r)) if r.status == 0 => {
                    let active: Vec<&str> = r.active.iter().map(|i| i.symbol.as_str()).collect();
                    println!("subscribed (request {}): {}", r.request_id, active.join(","));
                    for x in &r.rejected {
                        println!("  refused {}: {}", x.item.symbol, describe_market_reject_reason(x.reason, Lang::En));
                    }
                }
                Some(Event::SubscribeResult(r)) => println!("request {} refused: {}", r.request_id, describe_reject_code(r.status, Lang::En)),
                Some(Event::MarketData(d)) => print_value(&d),
                Some(Event::MarketNotice(n)) => println!(
                    "notice: {} {} {:?}{}",
                    describe_market_notice_kind(n.kind, Lang::En),
                    n.symbol,
                    n.text,
                    if n.state != 0 { format!(" ({})", describe_market_state(n.state, Lang::En)) } else { String::new() }
                ),
                Some(Event::LoggedIn { reconnect: true, .. }) => println!("reconnected; the SDK subscribes again"),
                Some(Event::Closed { .. }) | None => break,
                Some(_) => {}
            },
            _ = &mut run_time => break,
            _ = tokio::signal::ctrl_c() => break,
        }
    }
    let _ = client.unsubscribe_market_all();
    client.close().await;
    ExitCode::SUCCESS
}
