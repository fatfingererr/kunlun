//! Errors, reject codes, and their English and Simplified Chinese descriptions.
//!
//! - `ClientError` covers local and transport failures; `is_retryable` says whether backing
//!   off and trying again can help (for login rejections it follows the server's error
//!   catalog).
//! - Server rejections carry a numeric `RejectCode` plus an English text. The text is for
//!   logs; show users `describe(lang)`, which comes from the SDK's own tables.
//! - `Describe` also covers sides, order types, statuses, markets, notifications, and
//!   connection states. Everything on the wire stays English.
//!
//! ```text
//! KUNLUN_PASSWORD=... cargo run -p kunlun-client --example 07_errors_i18n -- \
//!     --addr 127.0.0.1:8888 --ca ca.pem --account A0010000001
//! ```

mod support;

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use kunlun_client::common::error_catalog;
use kunlun_client::i18n::describe_reject_code;
use kunlun_client::{
    ClientError, ConnState, Describe, Event, Lang, Market, NewOrderRequest, OrdStatus, Price, RejectCode, Side,
};

/// Prints `x` in both languages.
fn both(label: &str, x: &dyn Describe) {
    println!(
        "  {label:<28} en: {:<45} zh-CN: {}",
        x.describe(Lang::En),
        x.describe(Lang::ZhCn)
    );
}

fn print_client_error(e: &ClientError) {
    println!("  {e}");
    println!("    retryable: {}", e.is_retryable());
    println!("    en:    {}", e.describe(Lang::En));
    println!("    zh-CN: {}", e.describe(Lang::ZhCn));
}

#[tokio::main]
async fn main() -> ExitCode {
    let settings = support::Settings::from_env_or_exit("07_errors_i18n", "");
    let (client, mut events) = match settings.builder().connect().await {
        Ok(connected) => connected,
        Err(e) => {
            support::print_error("connect failed", &e);
            return ExitCode::from(1);
        }
    };

    // 1. Local validation: nothing is sent
    println!("an order with quantity 0:");
    let bad = NewOrderRequest::limit(
        Market::Fx,
        "EURUSD",
        Side::Buy,
        Price::new(108_345, 5).expect("price"),
        0,
    );
    if let Err(e) = client.new_order(bad) {
        print_client_error(&e);
    }

    // 2. Errors a program meets while connecting or sending
    println!("\nother client errors:");
    let samples = [
        ClientError::LoginRejected {
            code: RejectCode::LoginFailed.as_u16(),
            text: "login failed".into(),
        },
        ClientError::LoginRejected {
            code: RejectCode::DownstreamUnavailable.as_u16(),
            text: "dispatch unavailable".into(),
        },
        ClientError::Io(Arc::new(std::io::Error::from(std::io::ErrorKind::ConnectionRefused))),
        ClientError::Timeout("login response"),
        ClientError::Closed,
    ];
    samples.iter().for_each(print_client_error);

    // 3. A server-side rejection: the market of `ABC123` cannot be determined
    println!("\nan order the server rejects:");
    match client.new_order(NewOrderRequest::limit(
        None::<Market>,
        "ABC123",
        Side::Buy,
        Price::new(100, 0).expect("price"),
        100,
    )) {
        Ok(client_ref) => {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, events.recv()).await {
                let code = match &ev {
                    Event::OrderStatus(s) if s.client_ref == client_ref && s.ord_status == OrdStatus::Rejected => {
                        s.reject_code
                    }
                    Event::Reject(r) if r.client_ref == client_ref => r.code,
                    _ => {
                        continue;
                    }
                };
                let slug = RejectCode::from_u16(code).map(|c| c.slug()).unwrap_or("unknown");
                println!(
                    "  code {code} ({slug}), retryable: {}",
                    error_catalog::is_retriable(u32::from(code))
                );
                println!("    en:    {}", describe_reject_code(code, Lang::En));
                println!("    zh-CN: {}", describe_reject_code(code, Lang::ZhCn));
                break;
            }
        }
        Err(e) => support::print_error("order not sent", &e),
    }
    client.close().await;

    // 4. Every reject code
    println!("\nreject codes:");
    for code in RejectCode::ALL {
        both(&format!("{} {}", code.as_u16(), code.slug()), code);
    }

    // 5. Enum values and states
    println!("\nother descriptions:");
    both("Side::Sell", &Side::Sell);
    both("OrdStatus::PartiallyFilled", &OrdStatus::PartiallyFilled);
    both("Market::CnA", &Market::CnA);
    both("ConnState::Reconnecting", &ConnState::Reconnecting);

    // Pick the language from configuration, never from the operating system
    let lang = Lang::parse("zh-CN").unwrap_or_default();
    println!("\n{} -> {}", lang.tag(), client.state().describe(lang));
    ExitCode::SUCCESS
}
