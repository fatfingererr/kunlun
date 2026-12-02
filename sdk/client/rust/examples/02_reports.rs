//! Read execution reports: today's reports from the account service, then live ones.
//!
//! Every report is a FIX 4.4 message in the kunlun dialect: 35=8 (execution report) or 35=9
//! (order cancel reject). The SDK decodes it into a header summary (`meta`) and a typed body
//! (`report`), and adds what the frame carries: `reply_seq` and the account.
//!
//! - `reply_seq` increases per account but is not contiguous; it is the starting point for
//!   `Query{RepliesSinceSeq}` and nothing else.
//! - The same report is identified by FIX `(49, 56, 34)` plus its trading day; the SDK drops
//!   repeats by default.
//!
//! ```text
//! KUNLUN_PASSWORD=... cargo run -p kunlun-client --example 02_reports -- \
//!     --addr 127.0.0.1:8888 --ca ca.pem --account A0010000001 --seconds 60
//! ```

mod support;

use std::process::ExitCode;

use kunlun_client::common::fix_protocol::dialect::decode_report;
use kunlun_client::{DecodedReport, Describe, Event, ExecEvent, Lang, Price, QueryKind, ValidatedReport};

fn px(p: &Option<Price>) -> String {
    p.map(|p| p.to_string()).unwrap_or_else(|| "-".into())
}

/// One line for the header fields every report has, one for its body.
fn print_report(meta: &ValidatedReport, report: &DecodedReport) {
    println!(
        "  header: 49={} 56={} 34={} 43={} 1={} 37={} 11={} 17={}",
        meta.sender_comp_id,
        meta.target_comp_id,
        meta.msg_seq_num,
        if meta.poss_dup { "Y" } else { "N" },
        meta.full_account,
        meta.order_id,
        meta.cl_ord_id,
        meta.exec_id.as_deref().unwrap_or("-")
    );
    match report {
        DecodedReport::Exec(er) => println!(
            "  35=8 {} / {}: {} {} {} qty={} px={} last={}@{} cum={} leaves={} avg={}{}",
            er.exec_type.describe(Lang::En),
            er.ord_status.describe(Lang::En),
            er.side.describe(Lang::En),
            er.symbol,
            er.market.describe(Lang::En),
            er.order_qty,
            px(&er.price),
            er.last_qty,
            px(&er.last_px),
            er.cum_qty,
            er.leaves_qty,
            px(&er.avg_px),
            er.text.as_ref().map(|t| format!(" text={t:?}")).unwrap_or_default()
        ),
        DecodedReport::CancelReject(cr) => println!(
            "  35=9 cancel/replace of {} rejected: 434={:?} 102={} status={} text={:?}",
            cr.orig_client_order_id,
            cr.response_to,
            cr.reason,
            cr.ord_status.describe(Lang::En),
            cr.text
        ),
    }
}

fn print_live(e: &ExecEvent) {
    println!(
        "report reply_seq={} trading_day={} source={} duplicate={} resend={}",
        e.reply_seq,
        e.trading_day,
        e.source.describe(Lang::En),
        e.duplicate,
        e.poss_resend
    );
    print_report(&e.meta, &e.report);
}

#[tokio::main]
async fn main() -> ExitCode {
    let settings = support::Settings::from_env_or_exit(
        "02_reports",
        "  --seconds <n>   how long to listen for live reports (default 30)",
    );
    let (client, mut events) = match settings.builder().connect().await {
        Ok(connected) => connected,
        Err(e) => {
            support::print_error("connect failed", &e);
            return ExitCode::from(1);
        }
    };

    // Today's reports so far, as cached by the account service, all parts assembled.
    match client.query(QueryKind::RepliesSinceSeq(0)).await {
        Ok(r) if r.is_ok() => {
            println!("{} report(s) so far today", r.replies.len());
            for rec in &r.replies {
                println!("report reply_seq={} received_us={}", rec.reply_seq, rec.ts_us);
                match decode_report(&rec.fix) {
                    Ok((meta, report)) => print_report(&meta, &report),
                    Err(e) => println!("  undecodable: {e}"),
                }
            }
        }
        Ok(r) => println!("query answered with status {}", r.status),
        Err(e) => support::print_error("query failed", &e),
    }

    // Live reports, each already decoded and checked for repeats.
    let run_time = settings.run_time(30);
    println!("listening for {} s ...", run_time.as_secs());
    let deadline = tokio::time::Instant::now() + run_time;
    while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, events.recv()).await {
        match ev {
            Event::Exec(e) => print_live(&e),
            Event::Closed { .. } => {
                break;
            }
            _ => {}
        }
    }
    println!("highest reply_seq seen: {:?}", client.max_reply_seq());
    client.close().await;
    ExitCode::SUCCESS
}
