//! Query today's orders, then one order by its kunlun order ID.
//!
//! The account service may split a large answer into several frames; the SDK joins them by
//! request ID and returns one `QueryResult`. A query the server cannot answer still returns
//! `Ok`, with a non-zero `status` that is a reject code (for example `5006`, order not found).
//!
//! `query` waits for the answer; `submit_query` returns at once and the answer arrives later
//! as `Event::QueryResult`, which suits event-loop programs.
//!
//! ```text
//! KUNLUN_PASSWORD=... cargo run -p kunlun-client --example 06_query_orders -- \
//!     --addr 127.0.0.1:8888 --ca ca.pem --account A0010000001 [--order-id 7]
//! ```

mod support;

use std::process::ExitCode;
use std::time::Duration;

use kunlun_client::i18n::describe_reject_code;
use kunlun_client::{Describe, Event, Lang, OrderSnapshot, QueryKind};

fn print_order(o: &OrderSnapshot) {
    println!(
        "  order_id={} clordid={} {} {} {} {} {} qty={} price={} cum={} leaves={} avg={} status={}",
        o.order_id,
        o.client_order_id,
        o.market.describe(Lang::En),
        o.symbol,
        o.side.describe(Lang::En),
        o.ord_type.describe(Lang::En),
        o.tif.describe(Lang::En),
        o.qty,
        o.price,
        o.cum_qty,
        o.leaves_qty,
        o.avg_px.map_or_else(|| "-".to_string(), |p| p.to_string()),
        o.ord_status.describe(Lang::En)
    );
}

#[tokio::main]
async fn main() -> ExitCode {
    let settings = support::Settings::from_env_or_exit(
        "06_query_orders",
        "  --order-id <n>  order to look up (default: the first order of the list)",
    );
    let (client, mut events) = match settings.builder().connect().await {
        Ok(connected) => connected,
        Err(e) => {
            support::print_error("connect failed", &e);
            return ExitCode::from(1);
        }
    };

    // All of today's orders
    let first = match client.query(QueryKind::Orders).await {
        Ok(r) if r.is_ok() => {
            println!("{} order(s) today, answered in {} part(s)", r.orders.len(), r.parts);
            r.orders.iter().for_each(print_order);
            r.orders.first().map(|o| o.order_id)
        }
        Ok(r) => {
            println!("orders query failed: {}", describe_reject_code(r.status, Lang::En));
            None
        }
        Err(e) => {
            support::print_error("orders query failed", &e);
            None
        }
    };

    // One order, without waiting: the answer comes back on the event stream
    let order_id = match settings.option("order-id") {
        Some(_) => settings.number("order-id", 0),
        None => first.unwrap_or(0),
    };
    let request_id = match client.submit_query(QueryKind::Order(order_id)) {
        Ok(id) => id,
        Err(e) => {
            support::print_error("order query not sent", &e);
            client.close().await;
            return ExitCode::from(1);
        }
    };
    println!("looking up order_id={order_id} (request {request_id})");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, events.recv()).await {
        let Event::QueryResult { request_id: id, result } = ev else {
            continue;
        };
        if id != request_id {
            continue;
        }
        match result {
            Ok(r) if r.is_ok() => r.orders.iter().for_each(print_order),
            Ok(r) => println!(
                "  not available: {} (code {})",
                describe_reject_code(r.status, Lang::En),
                r.status
            ),
            Err(e) => support::print_error("order query failed", &e),
        }
        break;
    }
    client.close().await;
    ExitCode::SUCCESS
}
