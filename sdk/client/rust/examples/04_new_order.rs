//! Send new orders: FX (`EURUSD`) and China A-share (`600519`), limit and market.
//!
//! A send only validates the order locally and queues it; it returns the request's
//! `client_ref`. The server assigns the ClOrdID (FIX tag 11) and the `order_id` (tag 37); the
//! outcome arrives as events:
//!
//! - `OrderStatus` from the account service, carrying the same `client_ref`: accepted (39=0,
//!   with the `order_id` and the ClOrdID) or rejected with a reject code;
//! - `Exec` reports (35=8) from the order service, identified by `order_id`: 150=0 new,
//!   150=F fills, and so on;
//! - `Reject` when dispatch refuses the message itself (format, rate limit, ...), carrying the
//!   same `client_ref`.
//!
//! `OrderStatus` and `Exec` travel different paths, so either may arrive first: reports for
//! an `order_id` not yet announced are kept until its status arrives.
//!
//! ```text
//! KUNLUN_PASSWORD=... cargo run -p kunlun-client --example 04_new_order -- \
//!     --addr 127.0.0.1:8888 --ca ca.pem --account A0010000001
//! ```

mod support;

use std::collections::BTreeMap;
use std::process::ExitCode;
use std::time::Duration;

use kunlun_client::i18n::describe_reject_code;
use kunlun_client::{
    DecodedReport, Describe, Event, ExecReport, Lang, Market, NewOrderRequest, OrdStatus, Price, Side, TimeInForce,
};

/// Whether no further report can follow for an order in this status.
fn is_final(s: OrdStatus) -> bool {
    matches!(
        s,
        OrdStatus::Filled | OrdStatus::Canceled | OrdStatus::Rejected | OrdStatus::Expired | OrdStatus::DoneForDay
    )
}

/// One order sent by this example.
struct Sent {
    what: String,
    order_id: Option<u64>,
    final_status: Option<OrdStatus>,
}

fn print_report(er: &ExecReport) {
    println!(
        "order_id={} clordid={} {}: status={} cum={} leaves={}",
        er.order_id,
        er.client_order_id,
        er.exec_type.describe(Lang::En),
        er.ord_status.describe(Lang::En),
        er.cum_qty,
        er.leaves_qty
    );
}

#[tokio::main]
async fn main() -> ExitCode {
    let settings = support::Settings::from_env_or_exit("04_new_order", "");
    let (client, mut events) = match settings.builder().connect().await {
        Ok(connected) => connected,
        Err(e) => {
            support::print_error("connect failed", &e);
            return ExitCode::from(1);
        }
    };

    let orders = [
        // FX limit: price 1.08345 is mantissa 108345 with 5 decimals; quantity in base units
        NewOrderRequest::limit(
            Market::Fx,
            "EURUSD",
            Side::Buy,
            Price::new(108_345, 5).expect("price"),
            100_000,
        ),
        // FX market order, immediate or cancel
        NewOrderRequest::market_order(Market::Fx, "EURUSD", Side::Sell, 100_000).with_tif(TimeInForce::Ioc),
        // A-share limit in shares (board lot 100); the exchange follows from the symbol
        NewOrderRequest::limit(Market::CnA, "600519", Side::Buy, "1688.00".parse().expect("price"), 100),
        // No market: the server detects it from the symbol
        NewOrderRequest::market_order(None::<Market>, "600519", Side::Sell, 100),
    ];

    // Orders by client_ref; reports that arrive before their order's status wait in `early`.
    let mut sent: BTreeMap<u32, Sent> = BTreeMap::new();
    let mut early: Vec<ExecReport> = Vec::new();
    for req in orders {
        let what = format!(
            "{} {} {}",
            req.side.describe(Lang::En),
            req.symbol,
            req.ord_type.describe(Lang::En)
        );
        match client.new_order(req) {
            Ok(client_ref) => {
                println!("queued {what}: ref={client_ref}");
                sent.insert(
                    client_ref,
                    Sent {
                        what,
                        order_id: None,
                        final_status: None,
                    },
                );
            }
            Err(e) => support::print_error(&format!("{what} not sent"), &e),
        }
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while sent.values().any(|o| o.final_status.is_none()) {
        let Ok(Some(ev)) = tokio::time::timeout_at(deadline, events.recv()).await else {
            break;
        };
        match ev {
            Event::OrderStatus(s) => {
                let Some(o) = sent.get_mut(&s.client_ref) else {
                    continue;
                };
                if s.ord_status == OrdStatus::Rejected {
                    println!(
                        "ref={} rejected by the account service: {} ({:?})",
                        s.client_ref,
                        describe_reject_code(s.reject_code, Lang::En),
                        s.text
                    );
                    o.final_status = Some(OrdStatus::Rejected);
                    continue;
                }
                println!(
                    "ref={} accepted: order_id={} clordid={} status={}",
                    s.client_ref,
                    s.order_id,
                    s.client_order_id,
                    s.ord_status.describe(Lang::En)
                );
                o.order_id = Some(s.order_id);
                for er in early.extract_if(.., |er| er.order_id == s.order_id) {
                    print_report(&er);
                    if is_final(er.ord_status) {
                        o.final_status = Some(er.ord_status);
                    }
                }
            }
            Event::Exec(e) => {
                let DecodedReport::Exec(er) = e.report else {
                    continue;
                };
                match sent.values_mut().find(|o| o.order_id == Some(er.order_id)) {
                    Some(o) => {
                        print_report(&er);
                        if is_final(er.ord_status) {
                            o.final_status = Some(er.ord_status);
                        }
                    }
                    None => early.push(er),
                }
            }
            Event::Reject(r) => {
                if let Some(o) = sent.get_mut(&r.client_ref) {
                    println!(
                        "ref={} refused: {} ({:?})",
                        r.client_ref,
                        describe_reject_code(r.code, Lang::En),
                        r.text
                    );
                    o.final_status = Some(OrdStatus::Rejected);
                }
            }
            _ => {}
        }
    }

    for (client_ref, o) in &sent {
        let id = o.order_id.map(|id| format!(" order_id={id}")).unwrap_or_default();
        match o.final_status {
            Some(s) => println!("ref={client_ref} {}{id}: {}", o.what, s.describe(Lang::En)),
            None => println!(
                "ref={client_ref} {}{id}: still open (see 05_cancel_replace to cancel it)",
                o.what
            ),
        }
    }
    client.close().await;
    ExitCode::SUCCESS
}
