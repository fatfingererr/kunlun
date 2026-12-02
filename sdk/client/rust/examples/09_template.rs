//! A starting point for a real program, in one self-contained file:
//!
//! - configuration from environment variables, with a usage message when something is missing;
//! - a first login that retries transient failures (the SDK only reconnects automatically
//!   after a session was established);
//! - one event loop that keeps an order book from `OrderStatus`, `Exec`, and `Reject` events:
//!   sends are matched to their answers by `client_ref`, orders and reports by `order_id`, and
//!   the server-assigned ClOrdID is kept for display;
//! - a clean shutdown on Ctrl+C that flushes queued frames before closing.
//!
//! Copy it into your own crate (with `kunlun-client` and `tokio` as dependencies) and put your
//! logic into `App::on_start` and `App::on_event`. With `--trade` it sends one small FX order.
//!
//! ```text
//! KUNLUN_GATEWAY_ADDR=127.0.0.1:8888 KUNLUN_TLS_CA=ca.pem KUNLUN_ACCOUNT=A0010000001 \
//! KUNLUN_PASSWORD=... cargo run -p kunlun-client --example 09_template -- [--trade]
//! ```

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use kunlun_client::i18n::describe_reject_code;
use kunlun_client::{
    parse_backup_ports, Client, ClientError, DecodedReport, DedupMode, Describe, Event, Events, FullAccount, Lang,
    Market, NewOrderRequest, OrdStatus, Price, QueryKind, ReconnectPolicy, Side, TrustAnchor,
};

/// Language of the messages shown to users; logs stay English.
const LANG: Lang = Lang::En;

/// Connection settings, read from the environment.
struct Config {
    addr: String,
    backup_ports: Vec<u16>,
    ca: PathBuf,
    account: FullAccount,
    password: String,
}

impl Config {
    fn from_env() -> Result<Config, String> {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
        let required = |name: &str| var(name).ok_or_else(|| format!("{name} is not set"));
        let (backup_ports, notes) = parse_backup_ports(var("KUNLUN_GATEWAY_BACKUP_PORTS").as_deref());
        for note in notes {
            eprintln!("warning: KUNLUN_GATEWAY_BACKUP_PORTS: {note}");
        }
        Ok(Config {
            addr: required("KUNLUN_GATEWAY_ADDR")?,
            backup_ports,
            ca: PathBuf::from(required("KUNLUN_TLS_CA")?),
            account: required("KUNLUN_ACCOUNT")?
                .parse()
                .map_err(|e| format!("KUNLUN_ACCOUNT: {e}"))?,
            password: required("KUNLUN_PASSWORD")?,
        })
    }
}

const USAGE: &str = "\
environment:
  KUNLUN_GATEWAY_ADDR      gateway address, e.g. 127.0.0.1:8888 (the host must be in the gateway certificate)
  KUNLUN_GATEWAY_BACKUP_PORTS
                           backup ports of the gateway, tried while the address cannot be connected
                           to, e.g. 8889,8890 (the default); none for no backup port
  KUNLUN_TLS_CA            gateway CA certificate (ca.pem from your operator)
  KUNLUN_ACCOUNT           account, e.g. A0010000001
  KUNLUN_PASSWORD          password
options:
  --trade                  send one small FX limit order after logging in";

/// Logs in, retrying failures that can pass (network trouble, a service still starting)
/// with growing pauses; anything else is returned at once.
async fn connect_with_retry(cfg: &Config) -> Result<(Client, Events), ClientError> {
    let mut pause = Duration::from_secs(1);
    let mut attempt = 1;
    loop {
        let builder = Client::builder(&cfg.addr)
            .backup_ports(cfg.backup_ports.iter().copied())
            .trust(TrustAnchor::CaPemFile(cfg.ca.clone()))
            .account(cfg.account)
            .password(&cfg.password)
            .reconnect(ReconnectPolicy::default())
            .dedup(DedupMode::Drop);
        match builder.connect().await {
            Ok(connected) => {
                return Ok(connected);
            }
            Err(e) if e.is_retryable() && attempt < 5 => {
                eprintln!(
                    "login attempt {attempt} failed ({e}); retrying in {} s",
                    pause.as_secs()
                );
                tokio::time::sleep(pause).await;
                pause = (pause * 2).min(Duration::from_secs(30));
                attempt += 1;
            }
            Err(e) => {
                return Err(e);
            }
        }
    }
}

/// What the program knows about one of its orders.
#[derive(Debug, Default)]
struct OrderState {
    clordid: String,
    status: Option<OrdStatus>,
    cum_qty: u64,
    leaves_qty: u64,
}

/// Application state and logic.
#[derive(Default)]
struct App {
    trade: bool,
    /// Orders by `order_id`
    orders: BTreeMap<u64, OrderState>,
    /// Sent requests by `client_ref`, until their answer arrives
    pending: BTreeMap<u32, String>,
    /// Requests the server refused, by `client_ref`
    refused: BTreeMap<u32, String>,
}

impl App {
    /// Runs once after the first login.
    fn on_start(&mut self, client: &Client) {
        // Load today's orders; the answer arrives as Event::QueryResult
        if let Err(e) = client.submit_query(QueryKind::Orders) {
            eprintln!("orders query not sent: {e}");
        }
        if self.trade {
            let order = NewOrderRequest::limit(
                Market::Fx,
                "EURUSD",
                Side::Buy,
                Price::new(108_345, 5).expect("price"),
                1_000,
            );
            match client.new_order(order) {
                Ok(client_ref) => {
                    println!("order queued: ref={client_ref}");
                    self.pending.insert(client_ref, "buy EURUSD 1000".into());
                }
                Err(e) => eprintln!("order not sent: {}", e.describe(LANG)),
            }
        }
    }

    /// Runs for every event.
    fn on_event(&mut self, client: &Client, ev: Event) {
        match ev {
            Event::QueryResult { result: Ok(r), .. } if r.kind == QueryKind::Orders => {
                for o in r.orders {
                    let state = self.orders.entry(o.order_id).or_default();
                    state.clordid = o.client_order_id;
                    state.status = Some(o.ord_status);
                    state.cum_qty = o.cum_qty;
                    state.leaves_qty = o.leaves_qty;
                }
                println!("order book loaded: {} order(s)", self.orders.len());
            }
            Event::OrderStatus(s) => {
                let what = self.pending.remove(&s.client_ref);
                if s.order_id == 0 {
                    // Rejected before an order ID and a ClOrdID were assigned
                    let problem = describe_reject_code(s.reject_code, LANG).to_string();
                    println!("order ref={} rejected: {problem}", s.client_ref);
                    self.refused
                        .insert(s.client_ref, format!("{} {problem}", what.unwrap_or_default()));
                    return;
                }
                let state = self.orders.entry(s.order_id).or_default();
                state.clordid = s.client_order_id.clone();
                if s.ord_status == OrdStatus::Rejected || state.status.is_none() {
                    state.status = Some(s.ord_status);
                }
                if s.ord_status == OrdStatus::Rejected {
                    println!(
                        "order {} ({}) rejected: {}",
                        s.order_id,
                        s.client_order_id,
                        describe_reject_code(s.reject_code, LANG)
                    );
                }
            }
            Event::Exec(e) => match &e.report {
                DecodedReport::Exec(er) => {
                    // Reports may arrive before the order's status: the order_id is enough.
                    let state = self.orders.entry(er.order_id).or_default();
                    state.status = Some(er.ord_status);
                    state.cum_qty = er.cum_qty;
                    state.leaves_qty = er.leaves_qty;
                    println!(
                        "order {}: {} ({})",
                        er.order_id,
                        er.exec_type.describe(LANG),
                        er.ord_status.describe(LANG)
                    );
                }
                DecodedReport::CancelReject(cr) => {
                    println!(
                        "request {} for order {} refused: {:?}",
                        cr.client_order_id, cr.order_id, cr.text
                    );
                }
            },
            Event::Reject(r) => {
                let what = self.pending.remove(&r.client_ref).unwrap_or_default();
                let problem = describe_reject_code(r.code, LANG).to_string();
                println!("message ref={} refused: {problem}", r.client_ref);
                self.refused.insert(r.client_ref, format!("{what} {problem}"));
            }
            Event::Notification(n) => println!(
                "notice: {}",
                kunlun_client::i18n::describe_notification_kind(n.kind, LANG)
            ),
            Event::Disconnected { reason } => println!("connection lost: {}", reason.describe(LANG)),
            Event::LoggedIn { reconnect: true, .. } => {
                println!("connection restored");
                // Missed reports follow as backfill; refresh anything else the program needs here.
                let _ = client.submit_query(QueryKind::Orders);
            }
            Event::Closed { error: Some(e) } => eprintln!("stopped: {}", e.describe(LANG)),
            _ => {}
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let cfg = match Config::from_env() {
        Ok(cfg) => cfg,
        Err(problem) => {
            eprintln!("{problem}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let (client, mut events) = match connect_with_retry(&cfg).await {
        Ok(connected) => connected,
        Err(e) => {
            eprintln!("login failed: {e}\n  {}", e.describe(LANG));
            return ExitCode::from(1);
        }
    };
    println!("logged in as {}", client.account());

    let mut app = App {
        trade: std::env::args().any(|a| a == "--trade"),
        ..App::default()
    };
    app.on_start(&client);
    loop {
        tokio::select! {
            ev = events.recv() => match ev {
                Some(ev) => app.on_event(&client, ev),
                None => break,
            },
            _ = tokio::signal::ctrl_c() => break,
        }
    }

    // Writes what is still queued, closes the session, and ends the event stream.
    client.close().await;
    while let Some(ev) = events.recv().await {
        app.on_event(&client, ev);
    }
    for (order_id, o) in &app.orders {
        println!(
            "order_id={order_id} clordid={} status={} cum={} leaves={}",
            if o.clordid.is_empty() { "-" } else { &o.clordid },
            o.status.map(|s| s.describe(LANG)).unwrap_or("-"),
            o.cum_qty,
            o.leaves_qty
        );
    }
    for (client_ref, what) in &app.refused {
        println!("ref={client_ref}: refused ({})", what.trim());
    }
    for (client_ref, what) in &app.pending {
        println!("ref={client_ref}: {what}, no answer yet");
    }
    ExitCode::SUCCESS
}
