//! Log in to the gateway over TLS with an account and a password.
//!
//! Prints the session of a successful login and measures one heartbeat round trip. A failed
//! login is reported with its reject code, its description, and whether trying again can
//! help.
//!
//! ```text
//! KUNLUN_PASSWORD=... cargo run -p kunlun-client --example 01_login -- \
//!     --addr 127.0.0.1:8888 --ca ca.pem --account A0010000001
//! ```

mod support;

use std::process::ExitCode;

use kunlun_client::i18n::describe_reject_code;
use kunlun_client::{ClientError, Describe, Event, Lang};

#[tokio::main]
async fn main() -> ExitCode {
    let settings = support::Settings::from_env_or_exit("01_login", "");

    // The first login is never retried by the SDK: a failure comes back from connect().
    let (client, mut events) = match settings.builder().no_reconnect().connect().await {
        Ok(connected) => connected,
        Err(ClientError::LoginRejected { code, text }) => {
            // The server's text is English; the description comes from the SDK's table.
            println!("login rejected: code {code}: {text}");
            println!("  meaning: {}", describe_reject_code(code, Lang::En));
            match code {
                2200 => println!("  check the account and the password"),
                2201 => println!("  the account is disabled; contact your operator"),
                _ => {}
            }
            return ExitCode::from(1);
        }
        Err(e @ ClientError::Tls(_)) => {
            support::print_error("TLS handshake failed", &e);
            println!("  check --ca (the gateway's ca.pem) and the host in --addr (a name or address in the gateway certificate)");
            return ExitCode::from(1);
        }
        Err(e) => {
            support::print_error("connect failed", &e);
            return ExitCode::from(1);
        }
    };

    // The first event is always the login.
    if let Some(Event::LoggedIn {
        session_id,
        server_time_ms,
        ..
    }) = events.recv().await
    {
        println!(
            "logged in: account={} session_id={session_id} server_time_ms={server_time_ms}",
            client.account()
        );
    }
    if let Some(login) = client.last_login() {
        println!("server text: {:?}", login.text);
    }
    println!("state: {}", client.state().describe(Lang::En));

    match client.ping().await {
        Ok(rtt) => println!("heartbeat round trip: {:.3} ms", rtt.as_secs_f64() * 1000.0),
        Err(e) => support::print_error("heartbeat failed", &e),
    }

    // There is no logout message: closing the connection ends the session.
    client.close().await;
    println!("state: {}", client.state().describe(Lang::En));
    ExitCode::SUCCESS
}
