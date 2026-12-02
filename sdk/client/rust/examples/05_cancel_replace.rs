//! Cancel and replace orders, and read the answers.
//!
//! - Cancels and replaces name the original order by its kunlun `order_id`. Every send returns
//!   the request's `client_ref`; the server assigns each request its own ClOrdID (`C...` for a
//!   cancel, `R...` for a replace), reported in tag 11 with the original order's ClOrdID in
//!   tag 41.
//! - A replace changes either the price or the total quantity, never both.
//! - Accepted requests produce 35=8 reports (150=5 replaced, 150=4 canceled). A request that
//!   cannot be carried out produces a 35=9 cancel reject (Tag 434 says whether a cancel or a
//!   replace was refused, Tag 102 the reason) or a `Reject` with a code and the request's
//!   `client_ref`.
//!
//! The example places a resting FX buy far below the market, moves its price, reduces its
//! quantity, cancels it, and finally cancels an order that does not exist.
//!
//! ```text
//! KUNLUN_PASSWORD=... cargo run -p kunlun-client --example 05_cancel_replace -- \
//!     --addr 127.0.0.1:8888 --ca ca.pem --account A0010000001
//! ```

mod support;

use std::collections::HashSet;
use std::process::ExitCode;
use std::time::Duration;

use kunlun_client::i18n::describe_reject_code;
use kunlun_client::{
    Client, DecodedReport, Describe, Event, Events, Lang, Market, NewOrderRequest, Price, ReplaceChange, Side,
};

/// Prints the events that concern this example's requests (`refs`) and order (`order_id`) until
/// `quiet` passes without one; returns the `order_id` of an accepted new order among `refs`.
async fn print_answers(
    events: &mut Events,
    refs: &HashSet<u32>,
    order_id: Option<u64>,
    quiet: Duration,
) -> Option<u64> {
    let mut accepted = None;
    while let Ok(Some(ev)) = tokio::time::timeout(quiet, events.recv()).await {
        match ev {
            Event::OrderStatus(s) if refs.contains(&s.client_ref) => {
                accepted = accepted.or(Some(s.order_id).filter(|id| *id != 0));
                let code = if s.reject_code != 0 {
                    format!(" ({})", describe_reject_code(s.reject_code, Lang::En))
                } else {
                    String::new()
                };
                println!(
                    "  status ref={} order_id={} clordid={} {}{code}",
                    s.client_ref,
                    s.order_id,
                    s.client_order_id,
                    s.ord_status.describe(Lang::En)
                );
            }
            Event::Exec(e) => match &e.report {
                DecodedReport::Exec(er) if Some(er.order_id) == order_id.or(accepted) => {
                    println!(
                        "  35=8 clordid={} orig={} {}: price={} qty={} cum={} leaves={} status={}",
                        er.client_order_id,
                        er.orig_client_order_id.as_deref().unwrap_or("-"),
                        er.exec_type.describe(Lang::En),
                        er.price.map(|p| p.to_string()).unwrap_or_else(|| "-".into()),
                        er.order_qty,
                        er.cum_qty,
                        er.leaves_qty,
                        er.ord_status.describe(Lang::En)
                    );
                }
                DecodedReport::CancelReject(cr) if Some(cr.order_id) == order_id.or(accepted) => {
                    println!(
                        "  35=9 clordid={} orig={}: {:?} refused, 102={}, order status {}, text {:?}",
                        cr.client_order_id,
                        cr.orig_client_order_id,
                        cr.response_to,
                        cr.reason,
                        cr.ord_status.describe(Lang::En),
                        cr.text
                    );
                }
                _ => {}
            },
            Event::Reject(r) if refs.contains(&r.client_ref) => {
                println!(
                    "  reject ref={}: {} ({:?})",
                    r.client_ref,
                    describe_reject_code(r.code, Lang::En),
                    r.text
                );
            }
            Event::Closed { .. } => {
                break;
            }
            _ => {}
        }
    }
    accepted
}

fn queued(what: &str, r: Result<u32, kunlun_client::ClientError>, refs: &mut HashSet<u32>) {
    match r {
        Ok(client_ref) => {
            println!("{what}: ref={client_ref}");
            refs.insert(client_ref);
        }
        Err(e) => support::print_error(&format!("{what} not sent"), &e),
    }
}

async fn run(client: &Client, events: &mut Events) {
    let quiet = Duration::from_secs(3);
    let mut refs = HashSet::new();

    let order = NewOrderRequest::limit(
        Market::Fx,
        "EURUSD",
        Side::Buy,
        Price::new(105_000, 5).expect("price"),
        100_000,
    );
    queued("new order", client.new_order(order), &mut refs);
    let Some(order_id) = print_answers(events, &refs, None, quiet).await else {
        println!("no answer to the order; is the account service running?");
        return;
    };
    let target = Some(order_id);

    // New price
    queued(
        "replace price",
        client.replace(order_id, ReplaceChange::Price(Price::new(105_100, 5).expect("price"))),
        &mut refs,
    );
    print_answers(events, &refs, target, quiet).await;

    // New total quantity
    queued(
        "replace quantity",
        client.replace(order_id, ReplaceChange::Qty(50_000)),
        &mut refs,
    );
    print_answers(events, &refs, target, quiet).await;

    queued("cancel", client.cancel(order_id), &mut refs);
    print_answers(events, &refs, target, quiet).await;

    // An order that does not exist: the answer is a Reject with a code
    queued("cancel unknown order", client.cancel(u64::MAX), &mut refs);
    print_answers(events, &refs, target, quiet).await;
}

#[tokio::main]
async fn main() -> ExitCode {
    let settings = support::Settings::from_env_or_exit("05_cancel_replace", "");
    let (client, mut events) = match settings.builder().connect().await {
        Ok(connected) => connected,
        Err(e) => {
            support::print_error("connect failed", &e);
            return ExitCode::from(1);
        }
    };
    run(&client, &mut events).await;
    client.close().await;
    ExitCode::SUCCESS
}
