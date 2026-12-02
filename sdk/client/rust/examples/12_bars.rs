//! Read the 5-minute bars of an A-share symbol over a range of Shanghai time, page by page.
//!
//! The gateway answers one page per request and the client asks for the next page with the
//! last page's cursor while more follow; `bars_all` does that loop (with a page limit and a
//! cancel flag) and reports every page as it arrives. Times are given and printed in Shanghai
//! time; on the wire they are UTC microseconds. A range holds the bars lying wholly inside it,
//! so 09:30-15:00 gives the 48 bars ending 09:35 ... 15:00 of a trading day. When there are no
//! bars the result says why (unknown symbol, unsupported period, invalid range, unavailable,
//! rate limited); an empty "ok" is a range without bars, such as a holiday.
//!
//! ```text
//! KUNLUN_PASSWORD=... cargo run -p kunlun-client --example 12_bars -- \
//!     --addr 127.0.0.1:8888 --ca ca.pem --account A0010000001 \
//!     --symbol 600519 --from "2026-11-02 09:30" --to "2026-11-02 15:00" --limit 20
//! ```

mod support;

use std::process::ExitCode;

use kunlun_client::i18n::{describe_bars_result, describe_reject_code};
use kunlun_client::{format_market_time, BarsEnd, BarsRequest, Lang, Market, DEFAULT_MAX_BAR_PAGES};

#[tokio::main]
async fn main() -> ExitCode {
    let settings = support::Settings::from_env_or_exit(
        "12_bars",
        "  --symbol <code>   A-share symbol (default 600519)\n  --from <time>     start, Shanghai time YYYY-MM-DD HH:MM (required)\n  --to <time>       end, Shanghai time YYYY-MM-DD HH:MM (required)\n  --limit <n>       bars per page (default: the gateway's)"
    );
    let symbol = settings.option("symbol").unwrap_or("600519").to_string();
    let (Some(from), Some(to)) = (settings.option("from"), settings.option("to")) else {
        eprintln!("12_bars: --from and --to are required");
        return ExitCode::from(2);
    };
    let req = match BarsRequest::cna_5m_local(symbol.as_str(), from, to) {
        Ok(r) => r.with_limit(u16::try_from(settings.number("limit", 0)).unwrap_or(u16::MAX)),
        Err(e) => {
            eprintln!("12_bars: {e}");
            return ExitCode::from(2);
        }
    };
    let (client, _events) = match settings.builder().connect().await {
        Ok(connected) => connected,
        Err(e) => {
            support::print_error("connect failed", &e);
            return ExitCode::from(1);
        }
    };
    let all = client
        .bars_all(&req, DEFAULT_MAX_BAR_PAGES, None, |page| {
            println!(
                "page: {} bar(s), more={} ({})",
                page.bars.len(),
                page.has_more,
                describe_bars_result(page.result, Lang::En)
            );
            for b in &page.bars {
                println!(
                    "  {} O={} H={} L={} C={} vol={}{}",
                    format_market_time(Market::CnA, b.bar_end_us),
                    b.open,
                    b.high,
                    b.low,
                    b.close,
                    b.volume,
                    if b.is_final { "" } else { " (forming)" }
                );
            }
        })
        .await;
    let code = match all {
        Ok(all) => {
            match all.end {
                BarsEnd::Complete => println!("{} bar(s) of {symbol} in {} page(s)", all.bars.len(), all.pages),
                BarsEnd::Failed if all.reject_code != 0 => {
                    println!("refused: {}", describe_reject_code(all.reject_code, Lang::En))
                }
                BarsEnd::Failed => println!("no bars: {}", describe_bars_result(all.result, Lang::En)),
                BarsEnd::PageLimit => println!(
                    "stopped after {} pages; continue after {}",
                    all.pages,
                    format_market_time(Market::CnA, all.next_cursor_us)
                ),
                BarsEnd::Cancelled => println!("cancelled"),
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            support::print_error("bars failed", &e);
            ExitCode::from(1)
        }
    };
    client.close().await;
    code
}
