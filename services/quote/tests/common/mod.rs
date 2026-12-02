//! Helpers of the quote service tests: a synthetic source answering like the K-line endpoint,
//! the service started in-process, subscribers (the shared `SubscriptionClient` and a raw
//! channel), and administration requests. Nothing here reaches beyond the loopback interface.

#![allow(dead_code)]

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use chrono::{Datelike, NaiveDate, TimeZone};
use chrono_tz::Tz;
use kunlun_common::market::MarketParams;
use kunlun_common::quote::admin::QuoteAdminAnswer;
use kunlun_common::quote::client::{DesiredSet, SubscriptionClient, SubscriptionEvent, SubscriptionSettings};
use kunlun_common::quote::sub::{ControlOp, MarketEvent, QuoteControl, QuoteControlAck, QuoteEventBatch, SubItem};
use kunlun_common::quote::{QuoteRequest, QuoteResponse, QuoteSymbol};
use kunlun_common::redundant_channel::{run_reconnect_loop, RedundantChannel, RedundantConfig, ServerPushHandler};
use kunlun_common::redundant_channel_config::RedundantChannelTomlRoot;
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE, STATUS_OK};
use kunlun_quote::app::{self, Deps, QuoteError, ShutdownReport};
use kunlun_quote::config::QuoteConfig;
use kunlun_quote::core::clock::Clock;
use kunlun_quote::markets::cna::schedule::{bar_ends, fetch_windows};
use kunlun_quote::markets::cna::source::scripted::ScriptedBars;
use kunlun_quote::markets::cna::source::{BarFetch, FetchOutcome, RawBar};
use kunlun_quote::store::Primary;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

/// Longest wait for anything in these tests.
pub const WAIT: Duration = Duration::from_secs(20);
/// Microseconds of a 5-minute bar.
pub const P: i64 = 300_000_000;

pub fn tz() -> Tz {
    "Asia/Shanghai".parse().unwrap()
}

/// Shanghai wall time as UTC unix microseconds.
pub fn sh(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> i64 {
    tz().with_ymd_and_hms(y, mo, d, h, mi, s)
        .single()
        .unwrap()
        .timestamp_micros()
}

/// Shanghai wall time of `us`, `HH:MM:SS`.
pub fn hms(us: i64) -> String {
    chrono::DateTime::from_timestamp_micros(us)
        .unwrap()
        .with_timezone(&tz())
        .format("%H:%M:%S")
        .to_string()
}

/// Price string of a bar: deterministic per bar end.
fn px(end: i64, add: i64) -> String {
    let cents = 1_000 + (end / P).rem_euclid(50) + add;
    format!("{}.{:02}0", cents / 100, cents % 100)
}

/// The answer of the K-line endpoint at `now` for weekdays other than `closed`: every bar that
/// has started (the forming one included), the newest `datalen`, oldest first, with the source
/// clock at `now`.
pub fn synthetic_except(req: &BarFetch, now: i64, closed: &BTreeSet<NaiveDate>) -> FetchOutcome {
    let ends = bar_ends(&fetch_windows(&MarketParams::cna_default().sessions), 300);
    let local = chrono::DateTime::from_timestamp_micros(now)
        .unwrap()
        .with_timezone(&tz())
        .naive_local();
    let mut day = local.date();
    let mut out: Vec<i64> = Vec::new();
    let want = usize::try_from(req.datalen).unwrap();
    for _ in 0..30 {
        if day.weekday().number_from_monday() <= 5 && !closed.contains(&day) {
            for e in ends.iter().rev() {
                let end = tz()
                    .from_local_datetime(&day.and_time(*e))
                    .single()
                    .unwrap()
                    .timestamp_micros();
                if end - P < now && out.len() < want {
                    out.push(end);
                }
            }
        }
        day = day.pred_opt().unwrap();
    }
    out.reverse();
    let bars = out
        .into_iter()
        .map(|end| RawBar {
            bar_end_us: end,
            open: px(end, 0),
            high: px(end, 2),
            low: px(end, -1),
            close: px(end, 1),
            volume: 1_000,
        })
        .collect();
    FetchOutcome::Bars {
        bars,
        http_status: 200,
        elapsed_ms: 1,
        server_now_us: Some(now),
    }
}

/// [`synthetic_except`] on every weekday.
pub fn synthetic(req: &BarFetch, now: i64) -> FetchOutcome {
    synthetic_except(req, now, &BTreeSet::new())
}

/// The close of the bar ending at `end` in [`synthetic`] answers.
pub fn close_of(end: i64) -> String {
    let s = px(end, 1);
    s[..s.len() - 1].to_string()
}

pub fn sym(s: &str) -> QuoteSymbol {
    QuoteSymbol {
        market: 2,
        symbol: s.into(),
    }
}

/// A service configuration on dynamic loopback ports, a fast pace, no holiday file.
pub fn config(dir: &Path) -> QuoteConfig {
    let mut cfg = QuoteConfig {
        base_dir: dir.to_path_buf(),
        ..QuoteConfig::default()
    };
    cfg.quote.data_dir = dir.join("data");
    cfg.database.sqlite_path = dir.join("data").join("quote.sqlite3");
    cfg.database.buffer.path = dir.join("data").join("quote-buffer.sqlite3");
    cfg.quote.metrics_interval_ms = 0;
    cfg.admin.bind = "127.0.0.1:0".into();
    cfg.listener.bind = "127.0.0.1:0".into();
    cfg.markets.cna.holidays_file = PathBuf::new();
    cfg.markets.cna.schedule.min_interval_ms = 50;
    // Requests are counted exactly here; the history fetch has its own tests (`history.rs`).
    cfg.markets.cna.schedule.history_bars = 0;
    cfg.shutdown.grace_ms = 500;
    cfg
}

/// A service running in this process.
pub struct Running {
    pub listener: SocketAddr,
    pub admin: SocketAddr,
    pub source: Arc<ScriptedBars>,
    pub clock: Clock,
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<Result<ShutdownReport, QuoteError>>,
}

impl Running {
    /// Stop it and return its report.
    pub async fn stop(mut self) -> ShutdownReport {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
        tokio::time::timeout(WAIT, self.task)
            .await
            .expect("service did not stop")
            .unwrap()
            .unwrap()
    }
}

/// Start the service of `cfg` with `clock` and the scripted `source` (no jitter).
pub async fn start(cfg: QuoteConfig, clock: Clock, source: Arc<ScriptedBars>) -> Running {
    start_inner(cfg, clock, source, true, None, None, None).await
}

/// [`start`] with `primary` as the store's MySQL.
pub async fn start_with_primary(
    cfg: QuoteConfig,
    clock: Clock,
    source: Arc<ScriptedBars>,
    primary: Primary,
) -> Running {
    start_inner(cfg, clock, source, true, Some(primary), None, None).await
}

/// Start the service of `cfg` with `clock` and the source its configuration names; `unused`
/// only fills [`Running::source`].
pub async fn start_with_config_source(cfg: QuoteConfig, clock: Clock, unused: Arc<ScriptedBars>) -> Running {
    start_inner(cfg, clock, unused, false, None, None, None).await
}

/// [`start`] with the scripted `fallbacks` (in rank order) after the scripted primary `source`.
pub async fn start_with_fallbacks(
    cfg: QuoteConfig,
    clock: Clock,
    source: Arc<ScriptedBars>,
    fallbacks: Vec<Arc<ScriptedBars>>,
) -> Running {
    start_inner(cfg, clock, source, true, None, Some(fallbacks), None).await
}

/// [`start`] with the scripted `revise` as the exchange source of `[markets.cna.revise]`.
pub async fn start_with_revise(
    cfg: QuoteConfig,
    clock: Clock,
    source: Arc<ScriptedBars>,
    revise: Arc<ScriptedBars>,
) -> Running {
    start_inner(cfg, clock, source, true, None, None, Some(revise)).await
}

fn deps(
    clock: &Clock,
    source: Option<Arc<ScriptedBars>>,
    primary: Option<Primary>,
    on_ready: impl Fn(SocketAddr, SocketAddr) + Send + Sync + 'static,
) -> Deps {
    Deps {
        clock: clock.clone(),
        source: source.map(|s| s as Arc<dyn kunlun_quote::markets::cna::source::CnaBarSource>),
        fallbacks: None,
        revise: None,
        jitter: Some(Arc::new(|| 0)),
        on_ready: Some(Arc::new(on_ready)),
        primary,
        instruments_clock: None,
    }
}

async fn start_inner(
    cfg: QuoteConfig,
    clock: Clock,
    source: Arc<ScriptedBars>,
    scripted: bool,
    primary: Option<Primary>,
    fallbacks: Option<Vec<Arc<ScriptedBars>>>,
    revise: Option<Arc<ScriptedBars>>,
) -> Running {
    let (ready_tx, ready_rx) = oneshot::channel::<(SocketAddr, SocketAddr)>();
    let slot = Arc::new(Mutex::new(Some(ready_tx)));
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let mut deps = deps(&clock, scripted.then(|| source.clone()), primary, move |l, a| {
        if let Some(tx) = slot.lock().unwrap().take() {
            let _ = tx.send((l, a));
        }
    });
    deps.fallbacks = fallbacks.map(|list| {
        list.into_iter()
            .map(|s| s as Arc<dyn kunlun_quote::markets::cna::source::CnaBarSource>)
            .collect()
    });
    deps.revise = revise.map(|s| s as Arc<dyn kunlun_quote::markets::cna::source::CnaBarSource>);
    let task = tokio::spawn(app::run_with(
        cfg,
        async move {
            let _ = stop_rx.await;
        },
        deps,
    ));
    let (listener, admin) = tokio::time::timeout(WAIT, ready_rx)
        .await
        .expect("service did not start")
        .expect("service failed");
    Running {
        listener,
        admin,
        source,
        clock,
        stop: Some(stop_tx),
        task,
    }
}

/// A service on a runtime of its own: [`Killable::kill`] drops that runtime, which ends the
/// service at once, the way a killed process ends (no shutdown, no last writes).
pub struct Killable {
    rt: Option<tokio::runtime::Runtime>,
    pub listener: SocketAddr,
    pub admin: SocketAddr,
}

impl Killable {
    /// Start the service of `cfg` with `clock` and the scripted `source`.
    pub fn start(cfg: QuoteConfig, clock: Clock, source: Arc<ScriptedBars>) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel::<(SocketAddr, SocketAddr)>();
        let tx = Mutex::new(Some(tx));
        let deps = deps(&clock, Some(source), None, move |l, a| {
            if let Some(tx) = tx.lock().unwrap().take() {
                let _ = tx.send((l, a));
            }
        });
        rt.spawn(app::run_with(cfg, std::future::pending(), deps));
        let (listener, admin) = rx.recv_timeout(WAIT).expect("service did not start");
        Self {
            rt: Some(rt),
            listener,
            admin,
        }
    }

    /// End the service at once.
    pub fn kill(&mut self) {
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

impl Drop for Killable {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Channel settings of a subscriber (one slot).
pub fn channel_config(role: &'static str) -> RedundantConfig {
    let mut resolved = RedundantChannelTomlRoot::default().resolve("order_quote");
    resolved.slot_count = 1;
    resolved.to_runtime(role, SHARD_ID_NONE)
}

/// A subscriber built on the shared client.
pub fn subscriber(
    name: &str,
    addr: SocketAddr,
) -> (
    SubscriptionClient,
    mpsc::Receiver<SubscriptionEvent>,
    Vec<JoinHandle<()>>,
) {
    subscriber_with_features(name, addr, &[])
}

/// [`subscriber`] declaring `features` in every control request.
pub fn subscriber_with_features(
    name: &str,
    addr: SocketAddr,
    features: &[&str],
) -> (
    SubscriptionClient,
    mpsc::Receiver<SubscriptionEvent>,
    Vec<JoinHandle<()>>,
) {
    let settings = SubscriptionSettings {
        request_timeout_ms: 3_000,
        ..SubscriptionSettings::new(name, addr.to_string())
    };
    let features = features.iter().map(|f| (*f).to_string()).collect();
    SubscriptionClient::start_with_features(settings, features, channel_config("order   "))
}

pub fn desired(items: &[(&str, Option<i64>)]) -> DesiredSet {
    items.iter().map(|(s, h)| (sym(s), *h)).collect()
}

/// The next client event that `pick` accepts; others are skipped.
pub async fn next_matching<T>(
    rx: &mut mpsc::Receiver<SubscriptionEvent>,
    mut pick: impl FnMut(&SubscriptionEvent) -> Option<T>,
) -> T {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let ev = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("no matching event in time")
            .expect("client stopped");
        if let Some(v) = pick(&ev) {
            return v;
        }
    }
}

/// A subscriber on a runtime of its own: [`Detached::kill`] drops that runtime, which closes
/// its connections the way a crashed process would.
pub struct Detached {
    rt: Option<tokio::runtime::Runtime>,
    pub client: SubscriptionClient,
    pub rx: mpsc::Receiver<SubscriptionEvent>,
}

impl Detached {
    pub fn start(name: &str, addr: SocketAddr) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (client, rx, _tasks) = {
            let _guard = rt.enter();
            subscriber(name, addr)
        };
        Self {
            rt: Some(rt),
            client,
            rx,
        }
    }

    /// Stop everything of the subscriber at once.
    pub fn kill(&mut self) {
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

impl Drop for Detached {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Bars `(symbol, bar_end_us, rev, final)` of events.
pub fn bar_keys(events: &[MarketEvent]) -> Vec<(String, i64, u32, bool)> {
    events
        .iter()
        .flat_map(|e| match e {
            MarketEvent::Cna(u) => u
                .bars
                .iter()
                .map(|b| (u.symbol.clone(), b.bar_end_us, b.rev, b.is_final))
                .collect::<Vec<_>>(),
            _ => vec![],
        })
        .collect()
}

struct PushTo(mpsc::UnboundedSender<QuoteEventBatch>);

impl ServerPushHandler for PushTo {
    fn handle(&self, _seq: u64, status: u8, payload: Vec<u8>) {
        if status == STATUS_OK {
            if let Ok(b) = QuoteEventBatch::decode(&payload) {
                let _ = self.0.send(b);
            }
        }
    }
}

/// A subscriber speaking the protocol directly: every request and push is visible.
pub struct Raw {
    channel: Arc<RedundantChannel<TcpTransport>>,
    pub pushes: mpsc::UnboundedReceiver<QuoteEventBatch>,
    tasks: Vec<JoinHandle<()>>,
    ids: AtomicU64,
}

impl Drop for Raw {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

impl Raw {
    pub fn connect(addr: SocketAddr) -> Self {
        let channel = RedundantChannel::new(
            ChannelId::new_v4(),
            Arc::new(TcpTransport::new(addr.to_string())),
            channel_config("gateway "),
            None,
            None,
        );
        let (tx, rx) = mpsc::unbounded_channel();
        channel.set_server_push_handler(Arc::new(PushTo(tx)));
        let tasks = vec![tokio::spawn(run_reconnect_loop(channel.clone(), 0))];
        Self {
            channel,
            pushes: rx,
            tasks,
            ids: AtomicU64::new(1),
        }
    }

    /// Send `payload` and return the reply bytes, retrying while the link comes up; an
    /// answer with an error status is returned as an error at once.
    pub async fn request(&self, payload: Vec<u8>) -> anyhow::Result<Bytes> {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            match self
                .channel
                .send_request(Bytes::from(payload.clone()), Duration::from_secs(3))
                .await
            {
                Ok(b) => {
                    return Ok(b);
                }
                Err(e) if e.to_string().contains("server ERR") || tokio::time::Instant::now() >= deadline => {
                    return Err(e);
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
    }

    pub async fn control(
        &self,
        subscriber: &str,
        instance: u64,
        op: ControlOp,
        items: Vec<SubItem>,
    ) -> QuoteControlAck {
        self.control_with(subscriber, instance, op, items, &[]).await
    }

    /// [`Raw::control`] declaring `features`.
    pub async fn control_with(
        &self,
        subscriber: &str,
        instance: u64,
        op: ControlOp,
        items: Vec<SubItem>,
        features: &[&str],
    ) -> QuoteControlAck {
        let request_id = self.ids.fetch_add(1, Ordering::Relaxed);
        let features = features.iter().map(|f| (*f).to_string()).collect();
        let req = QuoteControl {
            request_id,
            subscriber: subscriber.into(),
            instance,
            op,
            items,
            features,
        };
        let reply = self
            .request(req.encode().unwrap())
            .await
            .expect("control request failed");
        let ack = QuoteControlAck::decode(&reply).unwrap();
        assert_eq!(ack.request_id, request_id);
        ack
    }

    pub async fn query(&self, symbols: &[QuoteSymbol]) -> QuoteResponse {
        self.query_with(symbols, false).await
    }

    /// [`Raw::query`] asking for the trading calendar as well when `calendar`.
    pub async fn query_with(&self, symbols: &[QuoteSymbol], calendar: bool) -> QuoteResponse {
        let request_id = self.ids.fetch_add(1, Ordering::Relaxed);
        let req = QuoteRequest {
            request_id,
            client: "test".into(),
            symbols: symbols.to_vec(),
            calendar,
        };
        let reply = self.request(req.encode().unwrap()).await.expect("query failed");
        let resp = QuoteResponse::decode(&reply).unwrap();
        assert_eq!(resp.request_id, request_id);
        resp
    }

    /// Send an admin query payload (`[0x1A][JSON]`, or anything else) and decode the answer.
    pub async fn admin(&self, payload: Vec<u8>) -> QuoteAdminAnswer {
        let reply = self.request(payload).await.expect("admin query failed");
        QuoteAdminAnswer::decode(&reply).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&reply)))
    }

    /// The next push.
    pub async fn next_push(&mut self) -> QuoteEventBatch {
        tokio::time::timeout(WAIT, self.pushes.recv())
            .await
            .expect("no push in time")
            .expect("channel closed")
    }
}

pub fn item(s: &str, since: Option<i64>) -> SubItem {
    SubItem::new(&sym(s), since)
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
}

/// GET `path` of the admin interface: status and body.
pub async fn get(admin: SocketAddr, path: &str) -> (u16, String) {
    let r = http().get(format!("http://{admin}{path}")).send().await.unwrap();
    (r.status().as_u16(), r.text().await.unwrap())
}

/// POST `path` of the admin interface: status and body.
pub async fn post(admin: SocketAddr, path: &str) -> (u16, String) {
    let r = http().post(format!("http://{admin}{path}")).send().await.unwrap();
    (r.status().as_u16(), r.text().await.unwrap())
}

/// GET `path` as JSON (status 200 expected).
pub async fn get_json(admin: SocketAddr, path: &str) -> serde_json::Value {
    let (status, body) = get(admin, path).await;
    assert_eq!(status, 200, "{path}: {body}");
    serde_json::from_str(&body).unwrap()
}

/// Wait until `check` holds, polling every 50 ms.
pub async fn eventually<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + WAIT;
    while !check().await {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
