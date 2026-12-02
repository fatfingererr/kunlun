//! kunlun-cli: command-line client for the kunlun gateway, built on the `kunlun-client` SDK.
//!
//! The SDK owns the connection (TLS, login, heartbeats, report dedup, optional reconnect);
//! this crate turns commands into SDK calls and prints every event as one line of text (bar
//! pages with one more line per bar, in Shanghai time unless `--utc`).
//!
//! | module | contents |
//! |---|---|
//! | [`commands`] | command parsing shared by the REPL and `--script` |
//! | [`counters`] | per-kind event counters behind `expect` and `status` |
//! | [`manager`] | `kunlun-cli manager …`: manager operations against kunlun-system (`kunlun-manager-client`) |
//! | [`render`] | text output of SDK events |
//! | [`runner`] | command execution, REPL, and batch mode |

pub mod commands;
pub mod counters;
pub mod manager;
pub mod render;
pub mod runner;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use kunlun_client::{Client, Event, Events};

use counters::Counters;
use runner::{Console, PendingDeposits};

/// Prints one event and advances its counter; marks the counters closed once the client stops. A
/// query answer prints with the deposits read for its request ([`PendingDeposits`]).
fn print_event(ev: &Event, client: &Client, counters: &Counters, deposits: &PendingDeposits) {
    let login = match ev {
        Event::LoggedIn { .. } => client.last_login(),
        _ => None,
    };
    let kept = match ev {
        Event::QueryResult { request_id, .. } => deposits.take(*request_id),
        _ => None,
    };
    if let Some(line) = render::render_with(ev, login.as_ref(), kept.as_ref()) {
        println!("{}", line.text);
        if let Some(kind) = line.kind {
            counters.bump(kind);
        }
    }
    if matches!(ev, Event::Closed { .. }) {
        counters.mark_closed();
    }
}

async fn print_events(mut events: Events, client: Client, counters: Arc<Counters>, deposits: Arc<PendingDeposits>) {
    while let Some(ev) = events.recv().await {
        print_event(&ev, &client, &counters, &deposits);
    }
    counters.mark_closed();
}

/// Runs the script (or the REPL when `script` is `None`) on a logged-in client while a
/// background task prints every event, then closes the connection. Returns the process exit
/// code: 0 success, 1 script failure.
pub async fn drive(
    client: Client,
    mut events: Events,
    script: Option<PathBuf>,
    linger: Duration,
    show_heartbeat: bool,
) -> ExitCode {
    let counters = Arc::new(Counters::default());
    let deposits = Arc::new(PendingDeposits::default());
    // The first event is the login; print it before any command runs.
    if let Some(ev) = events.recv().await {
        print_event(&ev, &client, &counters, &deposits);
    }
    let printer = tokio::spawn(print_events(events, client.clone(), counters.clone(), deposits.clone()));
    let console = Console {
        client,
        counters,
        deposits,
        show_heartbeat,
    };
    let code = match script {
        Some(path) => match runner::run_script(&console, &path, linger).await {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::from(1),
            Err(e) => {
                println!("!! {e}");
                ExitCode::from(1)
            }
        },
        None => {
            runner::run_repl(&console).await;
            ExitCode::SUCCESS
        }
    };
    console.client.close().await;
    let _ = printer.await;
    code
}

/// Exit code for a failed connection or login.
pub const EXIT_LOGIN_FAILED: u8 = 2;
