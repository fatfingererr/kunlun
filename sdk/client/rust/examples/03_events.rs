//! Watch the event stream: connection lifecycle and server notifications.
//!
//! The SDK turns every downstream message into an [`Event`] and adds lifecycle events of its
//! own: `LoggedIn`, `Disconnected`, `Reconnecting`, `BackfillDone`, and the final `Closed`.
//! Notifications announce market halts and resumes, a forced logout, or a service shutdown;
//! notification kind 8 is a system announcement ([`kunlun_client::announcement`]), printed with
//! its code, severity, text and end.
//!
//! Stop with Ctrl+C, or let `--seconds` run out.
//!
//! ```text
//! KUNLUN_PASSWORD=... cargo run -p kunlun-client --example 03_events -- \
//!     --addr 127.0.0.1:8888 --ca ca.pem --account A0010000001 --seconds 120
//! ```

mod support;

use std::process::ExitCode;

use kunlun_client::i18n::{
    describe_bars_result, describe_market_notice_kind, describe_market_state, describe_notification_kind,
    describe_reject_code,
};
use kunlun_client::{announcement, Describe, Event, Lang};

fn print_event(ev: &Event) {
    match ev {
        Event::LoggedIn {
            session_id, reconnect, ..
        } => println!("[login] session_id={session_id} reconnect={reconnect}"),
        Event::Disconnected { reason } => println!("[disconnected] {} ({reason:?})", reason.describe(Lang::En)),
        Event::Reconnecting {
            attempt,
            delay,
            last_error,
        } => {
            let why = last_error
                .as_ref()
                .map(|e| format!(", last attempt: {}", e.describe(Lang::En)))
                .unwrap_or_default();
            println!("[reconnecting] attempt {attempt} in {} ms{why}", delay.as_millis());
        }
        Event::BackfillDone {
            since_reply_seq,
            replayed,
        } => println!("[backfill] {replayed} missed report(s) after reply_seq {since_reply_seq}"),
        Event::Notification(n) if announcement(n).is_some() => {
            let a = announcement(n).expect("checked above");
            if a.is_ended() {
                println!("[announcement] #{} ended", a.id);
            } else {
                println!(
                    "[announcement] #{} {} {} {:?} end_ms={:?}",
                    a.id,
                    a.code_text(),
                    a.sev.describe(Lang::En),
                    a.text(Lang::En),
                    a.end_ms
                );
            }
        }
        Event::Notification(n) => println!(
            "[notification] {} market={} ts_ms={} text={:?}",
            describe_notification_kind(n.kind, Lang::En),
            n.market.map(|m| m.describe(Lang::En)).unwrap_or("-"),
            n.ts_ms,
            n.text
        ),
        Event::Reject(r) => println!(
            "[reject] {} ref={} text={:?}",
            describe_reject_code(r.code, Lang::En),
            r.client_ref,
            r.text
        ),
        Event::OrderStatus(s) => println!(
            "[order] ref={} order_id={} clordid={} {}",
            s.client_ref,
            s.order_id,
            s.client_order_id,
            s.ord_status.describe(Lang::En)
        ),
        Event::Exec(e) => println!(
            "[report] reply_seq={} clordid={} source={}",
            e.reply_seq,
            e.meta.cl_ord_id,
            e.source.describe(Lang::En)
        ),
        Event::QueryResult { request_id, .. } => println!("[query] answer to request {request_id}"),
        Event::SubscribeResult(r) => println!(
            "[market] answer to request {} status={} active={}",
            r.request_id,
            r.status,
            r.active.len()
        ),
        Event::MarketData(d) => println!(
            "[market] {} close={} bar_end_us={} final={}",
            d.symbol, d.close, d.bar_end_us, d.is_final
        ),
        Event::MarketNotice(n) => println!(
            "[market] {} {} {:?}",
            describe_market_notice_kind(n.kind, Lang::En),
            describe_market_state(n.state, Lang::En),
            n.text
        ),
        Event::BarsResult { request_id, result } => match result {
            Ok(p) => println!(
                "[bars] page for request {request_id}: {} bar(s) more={} ({})",
                p.bars.len(),
                p.has_more,
                describe_bars_result(p.result, Lang::En)
            ),
            Err(e) => println!("[bars] request {request_id} failed: {}", e.describe(Lang::En)),
        },
        Event::UndecodableFrame { msg_type, error } => println!("[undecodable] type 0x{msg_type:02X}: {error}"),
        Event::Closed { error } => match error {
            Some(e) => println!("[closed] {}", e.describe(Lang::En)),
            None => println!("[closed]"),
        },
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let settings = support::Settings::from_env_or_exit("03_events", "  --seconds <n>   how long to watch (default 60)");
    // Reconnect is on by default, so a restart of the gateway shows the whole cycle.
    let (client, mut events) = match settings.builder().connect().await {
        Ok(connected) => connected,
        Err(e) => {
            support::print_error("connect failed", &e);
            return ExitCode::from(1);
        }
    };

    let run_time = tokio::time::sleep(settings.run_time(60));
    tokio::pin!(run_time);
    let mut last_state = client.state();
    println!("state: {}", last_state.describe(Lang::En));
    loop {
        tokio::select! {
            ev = events.recv() => {
                let Some(ev) = ev else {
                    break;
                };
                print_event(&ev);
                if client.state() != last_state {
                    last_state = client.state();
                    println!("state: {}", last_state.describe(Lang::En));
                }
            }
            _ = &mut run_time => {
                break;
            }
            _ = tokio::signal::ctrl_c() => {
                break;
            }
        }
    }

    client.close().await;
    // The stream ends right after the final Closed event.
    while let Some(ev) = events.recv().await {
        print_event(&ev);
    }
    ExitCode::SUCCESS
}
