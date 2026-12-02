//! Automatic reconnect, backfill of missed reports, and duplicate handling.
//!
//! When the connection drops, the SDK reports `Disconnected`, waits according to the
//! `ReconnectPolicy` (exponential backoff with jitter), and logs in again. After a successful
//! re-login it asks the account service for every report after the highest `reply_seq` it has
//! seen, delivers them with `source = Backfill`, and finishes with `BackfillDone`.
//!
//! Sends fail with `ClientError::Closed` while disconnected; nothing is queued for later.
//! A login rejection that cannot succeed on retry (wrong password, disabled account) stops
//! reconnecting with `Closed { error }`.
//!
//! This example flags duplicates instead of dropping them, so resends are visible. Restart the
//! gateway or dispatch while it runs to watch the cycle. Stop with Ctrl+C.
//!
//! ```text
//! KUNLUN_PASSWORD=... cargo run -p kunlun-client --example 08_reconnect_gapfill -- \
//!     --addr 127.0.0.1:8888 --ca ca.pem --account A0010000001 --seconds 600
//! ```

mod support;

use std::process::ExitCode;
use std::time::Duration;

use kunlun_client::{DedupMode, Describe, Event, ExecSource, Lang, ReconnectPolicy};

#[tokio::main]
async fn main() -> ExitCode {
    let settings = support::Settings::from_env_or_exit(
        "08_reconnect_gapfill",
        "  --seconds <n>   how long to run (default 300)",
    );
    let policy = ReconnectPolicy {
        initial_delay: Duration::from_millis(500),
        max_delay: Duration::from_secs(15),
        multiplier: 2.0,
        jitter: 0.2,
        // Give up after 50 failed attempts in a row; `None` keeps trying
        max_attempts: Some(50),
        ..ReconnectPolicy::default()
    };
    let (client, mut events) = match settings
        .builder()
        .reconnect(policy)
        .dedup(DedupMode::Flag)
        .backfill(true)
        .connect()
        .await
    {
        Ok(connected) => connected,
        Err(e) => {
            support::print_error("connect failed", &e);
            return ExitCode::from(1);
        }
    };

    let (mut live, mut backfilled, mut duplicates) = (0usize, 0usize, 0usize);
    let run_time = tokio::time::sleep(settings.run_time(300));
    tokio::pin!(run_time);
    loop {
        let ev = tokio::select! {
            ev = events.recv() => ev,
            _ = &mut run_time => {
                break;
            }
            _ = tokio::signal::ctrl_c() => {
                break;
            }
        };
        let Some(ev) = ev else {
            break;
        };
        match ev {
            Event::LoggedIn {
                session_id, reconnect, ..
            } => {
                // The address reached: the gateway address or one of its backup ports.
                let addr = client.connected_addr().map_or_else(|| "-".to_string(), |t| t.addr);
                println!("logged in: session_id={session_id} reconnect={reconnect} addr={addr}");
            }
            Event::Disconnected { reason } => {
                println!(
                    "disconnected: {}; highest reply_seq so far: {:?}",
                    reason.describe(Lang::En),
                    client.max_reply_seq()
                );
            }
            Event::Reconnecting {
                attempt,
                delay,
                last_error,
            } => match last_error {
                Some(e) => println!(
                    "reconnect attempt {attempt} in {} ms (previous: {e}, retryable: {})",
                    delay.as_millis(),
                    e.is_retryable()
                ),
                None => println!("reconnect attempt {attempt} in {} ms", delay.as_millis()),
            },
            Event::BackfillDone {
                since_reply_seq,
                replayed,
            } => {
                println!("backfill done: {replayed} new report(s) after reply_seq {since_reply_seq}");
            }
            Event::Exec(e) => {
                if e.duplicate {
                    duplicates += 1;
                } else if e.source == ExecSource::Backfill {
                    backfilled += 1;
                } else {
                    live += 1;
                }
                println!(
                    "report reply_seq={} 34={} clordid={} source={} duplicate={} resend={}",
                    e.reply_seq,
                    e.meta.msg_seq_num,
                    e.meta.cl_ord_id,
                    e.source.describe(Lang::En),
                    e.duplicate,
                    e.poss_resend
                );
            }
            Event::Closed { error } => {
                match error {
                    Some(e) => support::print_error("stopped reconnecting", &e),
                    None => println!("closed"),
                }
                break;
            }
            _ => {}
        }
    }
    println!("reports: {live} live, {backfilled} from backfill, {duplicates} duplicate(s) flagged");
    client.close().await;
    ExitCode::SUCCESS
}
