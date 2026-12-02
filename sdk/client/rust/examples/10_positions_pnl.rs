//! Query the account's positions, its PnL per market and currency, and the PnL of its orders.
//!
//! These queries (kinds 5, 6, and 7) are answered by the position service with the figures at
//! the time of the query; ask again for fresh ones. Amounts are exact fixed-point values
//! (`Amount`, ten decimal places). `realized` and `unrealized` already include fee and tax;
//! `fee` and `tax` are the day's totals and only enter `day_net` (`day_pnl − fee − tax`).
//! Figures of different currencies are never added up. While the position service is
//! unavailable the answers carry status `6003`; orders and the other queries are unaffected.
//!
//! The positions are asked with their round ([`QueryKind::PositionsCosts`]): each line shows the
//! established cost `avg_cost` (FIFO cost of the open lots, fee and tax included, per share) and
//! the liquidation cost `lc` of the round (the closes since the position last left zero, net of
//! their fee and tax, per share), with the day the round started (`0`: held before tracking
//! started). A service without rounds answers with the plain positions and `rounds` stays empty.
//!
//! ```text
//! KUNLUN_PASSWORD=... cargo run -p kunlun-client --example 10_positions_pnl -- \
//!     --addr 127.0.0.1:8888 --ca ca.pem --account A0010000001 [--order-id 7]
//! ```

mod support;

use std::process::ExitCode;

use kunlun_client::i18n::describe_reject_code;
use kunlun_client::{Describe, Lang, Price, QueryKind, QueryResult};

fn px(p: Option<Price>) -> String {
    p.map_or_else(|| "-".into(), |p| p.to_string())
}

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

#[tokio::main]
async fn main() -> ExitCode {
    let settings = support::Settings::from_env_or_exit(
        "10_positions_pnl",
        "  --order-id <n>  order whose PnL to show alone (default: all of today)",
    );
    let (client, _events) = match settings.builder().connect().await {
        Ok(connected) => connected,
        Err(e) => {
            support::print_error("connect failed", &e);
            return ExitCode::from(1);
        }
    };

    if let Some(r) = answered("positions", client.query(QueryKind::PositionsCosts).await) {
        println!("{} position(s)", r.positions.len());
        for (i, p) in r.positions.iter().enumerate() {
            // One entry per position when the service sends rounds; none from an older service.
            let round = r.rounds.get(i).copied().flatten();
            let since = match round {
                Some(c) if p.qty != 0 => c.since_day.to_string(),
                _ => "-".into(),
            };
            println!(
                "  {} {} {} qty={} (day start {}) avg_cost={} lc={} since={} mark={} ({}) day_net={} realized={} unrealized={} fee={} tax={} {}",
                p.market.describe(Lang::En),
                p.symbol,
                p.trade_class,
                p.qty,
                p.q_open,
                px(p.avg_cost),
                px(round.and_then(|c| c.lc)),
                since,
                px(p.mark),
                p.mark_kind.as_str(),
                p.figures.day_net,
                p.figures.realized,
                p.figures.unrealized,
                p.figures.fee,
                p.figures.tax,
                p.ccy
            );
        }
    }

    if let Some(r) = answered("account PnL", client.query(QueryKind::AccountPnl).await) {
        for t in &r.pnl {
            println!(
                "  {} {} day {}: day_pnl={} fee={} tax={} day_net={} realized={} unrealized={} ({} position(s))",
                t.market.describe(Lang::En),
                t.ccy,
                t.trading_day,
                t.figures.day_pnl,
                t.figures.fee,
                t.figures.tax,
                t.figures.day_net,
                t.figures.realized,
                t.figures.unrealized,
                t.positions
            );
        }
    }

    let order_id = settings.number("order-id", 0);
    if let Some(r) = answered("order PnL", client.query(QueryKind::OrderPnls(order_id)).await) {
        for o in &r.order_pnls {
            let row = if o.is_carry_row() {
                "carried in".to_string()
            } else {
                format!("order_id={}", o.order_id)
            };
            println!(
                "  {row} {} {} filled={} open={} day_net={} realized={} unrealized={} {}",
                o.symbol,
                o.side.map_or("-", |s| s.describe(Lang::En)),
                o.fill_qty,
                o.open_qty,
                o.figures.day_net,
                o.figures.realized,
                o.figures.unrealized,
                o.ccy
            );
        }
    }
    client.close().await;
    ExitCode::SUCCESS
}
