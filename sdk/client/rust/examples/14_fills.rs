//! Read the fill history of the logged-in account in one A-share symbol, page by page.
//!
//! The gateway answers one page per request with the account's own fills (as kunlun-position
//! booked them), oldest first, and the client asks for the next page with the last page's
//! cursor while more follow; `fills_all` does that loop. This example drives the pages itself so
//! that each page and its cursor show. Times are given and printed in Shanghai time; on the wire
//! they are UTC microseconds, `from` inclusive and `to` exclusive. When there are no fills the
//! result says why (invalid symbol, range or cursor, unavailable, rate limited); an empty "ok" is
//! a range without fills. A server without the fill history rejects the request with 4004.
//!
//! ```text
//! KUNLUN_PASSWORD=... cargo run -p kunlun-client --example 14_fills -- \
//!     --addr 127.0.0.1:8888 --ca ca.pem --account A0010000001 \
//!     --symbol 600519 --from "2026-11-01 00:00" --to "2026-12-01 00:00" --limit 20
//! ```

mod support;

use std::process::ExitCode;

use kunlun_client::i18n::describe_reject_code;
use kunlun_client::{format_market_time, parse_market_time, FillsRequest, FillsResult, Lang, Market};

/// Pages read at most.
const MAX_PAGES: usize = 200;

#[tokio::main]
async fn main() -> ExitCode {
    let settings = support::Settings::from_env_or_exit(
        "14_fills",
        "  --symbol <code>   A-share symbol (default 600519)\n  --from <time>     start, Shanghai time YYYY-MM-DD HH:MM (default 2026-01-01 00:00)\n  --to <time>       end (exclusive), Shanghai time YYYY-MM-DD HH:MM (default: now)\n  --limit <n>       fills per page (default: the server's)"
    );
    let symbol = settings.option("symbol").unwrap_or("600519").to_string();
    let from = match parse_market_time(Market::CnA, settings.option("from").unwrap_or("2026-01-01 00:00")) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("14_fills: --from: {e}");
            return ExitCode::from(2);
        }
    };
    let to = match settings.option("to").map(|t| parse_market_time(Market::CnA, t)) {
        Some(Ok(t)) => t,
        Some(Err(e)) => {
            eprintln!("14_fills: --to: {e}");
            return ExitCode::from(2);
        }
        None => chrono::Utc::now().timestamp_micros() + 60_000_000,
    };
    let limit = u16::try_from(settings.number("limit", 0)).unwrap_or(u16::MAX);
    let (client, _events) = match settings.builder().connect().await {
        Ok(connected) => connected,
        Err(e) => {
            support::print_error("connect failed", &e);
            return ExitCode::from(1);
        }
    };
    println!(
        "fills of {} in {symbol} from {} to {}",
        settings.account,
        format_market_time(Market::CnA, from),
        format_market_time(Market::CnA, to)
    );
    let mut req = FillsRequest {
        limit,
        ..FillsRequest::cna(&symbol, from, to)
    };
    let (mut total, mut buys, mut sells) = (0usize, 0u64, 0u64);
    let mut code = ExitCode::SUCCESS;
    for page_no in 1..=MAX_PAGES {
        let page = match client.fills_page(&req).await {
            Ok(p) => p,
            Err(e) => {
                support::print_error("fills failed", &e);
                code = ExitCode::from(1);
                break;
            }
        };
        if page.reject_code != 0 {
            println!(
                "refused: {} ({})",
                describe_reject_code(page.reject_code, Lang::En),
                if page.not_served() {
                    "the server has no fill history"
                } else {
                    "see the code"
                }
            );
            code = ExitCode::from(1);
            break;
        }
        match page.fills_result() {
            Some(FillsResult::Ok) => {}
            Some(FillsResult::RateLimited) => {
                println!("page {page_no}: rate limited, asking again shortly");
                tokio::time::sleep(kunlun_client::fills::FILLS_RATE_RETRY_DELAY).await;
                continue;
            }
            other => {
                println!("no fills: {}", other.map_or("unknown result", |r| r.as_str()));
                code = ExitCode::from(1);
                break;
            }
        }
        println!(
            "page {page_no}: {} fill(s), more={} next_cursor={:?}",
            page.items.len(),
            page.has_more,
            page.next_cursor
        );
        for f in &page.items {
            println!(
                "  {} {:<4} {:>8} @ {:<10} exec_id={} order={} class={}",
                format_market_time(Market::CnA, f.transact_us),
                format!("{:?}", f.side),
                f.qty,
                f.price.to_string(),
                f.exec_id,
                f.order_id,
                f.trade_class
            );
            match f.side {
                kunlun_client::Side::Buy => buys += f.qty,
                kunlun_client::Side::Sell => sells += f.qty,
            }
        }
        total += page.items.len();
        if !page.has_more {
            println!("{total} fill(s) of {symbol}: bought {buys} share(s), sold {sells} share(s)");
            break;
        }
        req.cursor = page.next_cursor;
    }
    client.close().await;
    code
}
