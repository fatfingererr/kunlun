//! Reports missed on K14, read back from reply's FIX log.
//!
//! Engine level: a pass over a real FIX log file books every report it can rebuild (free text
//! with spaces included), dead-letters lines whose checksum fails or that are not FIX, leaves a
//! partial last line for the next pass, records how far it read, and after a restart reads
//! nothing twice.
//!
//! Whole service against a stand-in reply that writes the FIX log and sends K14 copies: 10,000
//! reports, of which a block in the middle and the block at the end are never copied (reply's
//! breaker open). The report after the middle block shows a reply_seq gap, waits while the block
//! is read back, and the end block is read back by the periodic pass within `interval_ms`,
//! without a restart; positions, figures at every level, lots, and the final FIFO matches with
//! their revisions equal an uninterrupted run. With the gap hints off, the missed reports are
//! booked after later ones (out of ExecID order) and still give the result of ExecID order.

mod common;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::engine::EngineOutput;
use kunlun_common::market::Price;
use kunlun_common::order_types::Side;
use kunlun_common::redundant_channel::{run_reconnect_loop, AckModel, RedundantChannel, RedundantConfig};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};
use kunlun_position::app::{run_with_clock, PositionError, ShutdownReport};
use kunlun_position::config::PositionConfig;
use kunlun_position::engine::actor::{Engine, EngineSettings, IngestOutcome};
use kunlun_position::engine::FillSource;
use kunlun_position::intake::decode::{self, DecodeCtx};
use kunlun_position::metrics::PositionMetrics;
use kunlun_position::query::views::{self, PnlFilter};
use kunlun_position::reconcile::fixlog::{FixLogReader, FIX_LOG_FILE};
use kunlun_position::store::dead_letter::DeadLetterWriter;
use kunlun_position::store::wal::WalRecord;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use common::*;

const DAY: u32 = 20261030;
/// T0 in microseconds; the FIX log of T0's UTC date is `20261030`.
const T0_US: i64 = 1_793_329_200_000_000;
const LOG_DATE: &str = "20261030";

/// Every PnL row of every level and every lot of a `/admin/*` body or an engine view, without
/// the FIFO revisions of the symbol rows (they count rebuilds, which depend on the arrival order).
fn rows_of(level_bodies: Vec<Value>, lots: Value) -> Vec<Value> {
    let mut out: Vec<Value> = level_bodies
        .into_iter()
        .flat_map(|b| b["rows"].as_array().cloned().unwrap_or_default())
        .collect();
    out.extend(lots["lots"].as_array().cloned().unwrap_or_default());
    for row in &mut out {
        if let Value::Object(m) = row {
            m.remove("fifo_rev");
        }
    }
    out
}

fn engine_rows(e: &Engine) -> Vec<Value> {
    let levels = kunlun_common::position::PnlLevel::ALL
        .iter()
        .map(|l| views::pnl(e, *l, &PnlFilter::default()))
        .collect();
    rows_of(levels, views::lots(e, &PnlFilter::default()))
}

struct Rig {
    cfg: PositionConfig,
    clock: TestClock,
    metrics: Arc<PositionMetrics>,
}

impl Rig {
    fn new(dir: &Path) -> Self {
        let mut cfg = PositionConfig::default();
        cfg.position.data_dir = dir.join("position");
        cfg.position.wal_initial_mb = 1;
        cfg.rollover.grace_ms = 0;
        Self {
            cfg,
            clock: TestClock::at(T0),
            metrics: Arc::new(PositionMetrics::default()),
        }
    }

    fn open(&self) -> Engine {
        let settings = EngineSettings::from_config(&self.cfg);
        let dl = Arc::new(DeadLetterWriter::new(&self.cfg.position.data_dir));
        let (mut e, _) = Engine::recover(
            settings,
            self.cfg.ledger_settings().unwrap(),
            self.cfg.charges.model().unwrap(),
            dl,
            self.metrics.clone(),
            self.clock.clock(),
        )
        .unwrap();
        e.check_days();
        e
    }

    fn dead_letters(&self) -> Vec<String> {
        DeadLetterWriter::new(&self.cfg.position.data_dir)
            .read_all()
            .into_iter()
            .map(|d| d.reason)
            .collect()
    }
}

fn append(log_dir: &Path, text: &str) {
    let dir = log_dir.join(LOG_DATE);
    std::fs::create_dir_all(&dir).unwrap();
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(FIX_LOG_FILE))
        .unwrap();
    f.write_all(text.as_bytes()).unwrap();
}

#[test]
fn a_pass_books_what_it_can_rebuild_and_files_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("logs");
    let mut reports = example_4_reports();
    // The first acknowledgement carries free text with spaces.
    if let EngineOutput::Exec(e) = &mut reports[0] {
        e.text = Some("accepted by the venue in 2 lots".into());
    }
    let line = |i: usize| log_line(&reports[i], i as u64 + 1, T0_US + i as i64);
    let mut text = line(0);
    text.push_str("[2026-10-30T03:00:00.000001] [INFO] FIX hello world\n");
    for i in 1..9 {
        text.push_str(&line(i));
    }
    // A second copy of report 6 whose checksum digit was damaged.
    let damaged = line(5);
    let at = damaged.rfind("10=").unwrap() + 5;
    let digit = damaged.as_bytes()[at];
    let mut damaged = damaged.into_bytes();
    damaged[at] = if digit == b'9' { b'0' } else { digit + 1 };
    text.push_str(std::str::from_utf8(&damaged).unwrap());
    // The last report is still being written.
    let last = line(9);
    let half = last.len() / 2;
    text.push_str(&last[..half]);
    append(&logs, &text);

    let rig = Rig::new(dir.path());
    let mut e = rig.open();
    let ctx = DecodeCtx::default();
    let mut reader = FixLogReader::new(&logs, e.reconcile_progress(), 3);
    let stats = e.reconcile_now(&mut reader, &ctx);
    assert_eq!(
        (stats.lines, stats.reports, stats.unrecoverable, stats.rejected),
        (11, 9, 2, 0),
        "{stats:?}"
    );
    assert_eq!(stats.pending_bytes, half as u64);
    assert_eq!(rig.dead_letters(), vec!["fixlog_unrecoverable", "fixlog_unrecoverable"]);
    assert_eq!(PositionMetrics::get(&rig.metrics.fixlog_unrecoverable), 2);
    assert_eq!(PositionMetrics::get(&rig.metrics.reconcile_recovered), 9);
    // The rest of the last line arrives: the next pass books it.
    append(&logs, &last[half..]);
    let stats = e.reconcile_now(&mut reader, &ctx);
    assert_eq!((stats.lines, stats.reports), (1, 1));

    // The same figures as the K14 copies of the same reports.
    let reference = Rig::new(&dir.path().join("ref"));
    let mut r = reference.open();
    for (i, out) in reports.iter().enumerate() {
        let report = decode::decode(frame(out, 1000 + i as u64, i as u64 + 1, false), &ctx, FillSource::Live).unwrap();
        r.ingest(report);
    }
    assert_eq!(engine_rows(&e), engine_rows(&r));
    assert!(e.verify());
    // The K14 copies of reports already read back are duplicates.
    let again = decode::decode(frame(&reports[3], 7, 4, false), &ctx, FillSource::Live).unwrap();
    assert_eq!(e.ingest(again), IngestOutcome::Duplicate);

    // The read offsets are in the WAL: after a restart nothing is read twice.
    e.wal().fsync_if_dirty();
    let progress = e.reconcile_progress().to_vec();
    assert_eq!(progress.len(), 1);
    assert!(wal_records(&rig.cfg.position.data_dir)
        .iter()
        .any(|w| matches!(w, WalRecord::ReconcileProgress(p) if p.files == progress)));
    drop(e);
    let mut e = rig.open();
    assert_eq!(e.reconcile_progress(), progress.as_slice());
    let mut reader = FixLogReader::new(&logs, e.reconcile_progress(), 3);
    let stats = e.reconcile_now(&mut reader, &ctx);
    assert_eq!((stats.lines, stats.reports), (0, 0));
}

// ========== Whole service ==========

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

struct Service {
    stop: Option<oneshot::Sender<()>>,
    join: JoinHandle<Result<ShutdownReport, PositionError>>,
}

impl Service {
    fn start(cfg: PositionConfig, clock: &TestClock) -> Self {
        let (tx, rx) = oneshot::channel::<()>();
        let join = tokio::spawn(run_with_clock(
            cfg,
            async move {
                let _ = rx.await;
            },
            clock.clock(),
        ));
        Self { stop: Some(tx), join }
    }

    async fn stop(mut self) -> ShutdownReport {
        let _ = self.stop.take().unwrap().send(());
        tokio::time::timeout(Duration::from_secs(20), self.join)
            .await
            .expect("shutdown timed out")
            .unwrap()
            .unwrap()
    }
}

fn service_config(dir: &Path, intake: u16, admin: u16, interval_ms: u64, hints: bool) -> PositionConfig {
    let path = |p: PathBuf| p.display().to_string().replace('\\', "/");
    let text = format!(
        "[position]\ndata_dir = '{data}'\nwal_initial_mb = 1\nsnapshot_interval_ms = 60000\nverify_interval_ms = 0\nmetrics_interval_ms = 0\n\n\
         [intake]\nbind = \"127.0.0.1:{intake}\"\nallowed_peers = [\"127.0.0.1\"]\n\n\
         [admin]\nbind = \"127.0.0.1:{admin}\"\n\n\
         [marks]\nmanual_file = ''\n\n\
         [rollover]\nday_check_interval_ms = 100\ngrace_ms = 0\n\n\
         [reconcile]\nenabled = true\nfix_log_dir = '{logs}'\ninterval_ms = {interval_ms}\non_reply_seq_gap = {hints}\non_cum_gap = {hints}\ngap_wait_ms = 5000\n\n\
         [bars]\nenabled = false\n\n\
         [shutdown]\ngrace_ms = 5000\n\n\
         [redundant_channel.overrides.position_intake]\nack_batch_size = 1\nack_batch_interval_ms = 5\n",
        data = path(dir.join("data")),
        logs = path(dir.join("logs"))
    );
    let file = dir.join("position.toml");
    std::fs::write(&file, text).unwrap();
    kunlun_position::app::bootstrap::load_config(&file).unwrap()
}

async fn reply_channel(port: u16) -> Arc<RedundantChannel<TcpTransport>> {
    let cfg = RedundantConfig {
        channel_label: "reply_position".into(),
        slot_count: 1,
        ack_model: AckModel::Cumulative,
        client_role: "reply   ".into(),
        shard_id: SHARD_ID_NONE,
        reconnect_backoff_initial_us: 20_000,
        reconnect_backoff_max_us: 200_000,
        outbox_high_water_bytes: 256 << 20,
        ..RedundantConfig::default()
    };
    let ch = RedundantChannel::new(
        ChannelId::new_v4(),
        Arc::new(TcpTransport::new(format!("127.0.0.1:{port}"))),
        cfg,
        None,
        None,
    );
    tokio::spawn(run_reconnect_loop(ch.clone(), 0));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !ch.any_slot_up().await {
        assert!(tokio::time::Instant::now() < deadline, "could not connect to position");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    ch
}

async fn http_get(port: u16, path: &str) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).await.unwrap();
    let text = String::from_utf8_lossy(&buf).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    (
        head.split_whitespace().nth(1).unwrap().parse().unwrap(),
        body.to_string(),
    )
}

async fn get_json(port: u16, path: &str) -> Value {
    let (status, body) = http_get(port, path).await;
    assert_eq!(status, 200, "{path}: {body}");
    serde_json::from_str(&body).unwrap()
}

async fn wait_ready(port: u16) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(Ok(mut s)) =
            tokio::time::timeout(Duration::from_millis(200), TcpStream::connect(("127.0.0.1", port))).await
        {
            let _ = s.shutdown().await;
            if http_get(port, "/ready").await.0 == 200 {
                return;
            }
        }
        assert!(tokio::time::Instant::now() < deadline, "position never became ready");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn metric(text: &str, name: &str) -> u64 {
    text.lines()
        .find_map(|l| l.strip_prefix(&format!("kunlun_position_{name} ")))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or_else(|| panic!("no {name} in metrics"))
}

async fn metrics(port: u16) -> String {
    http_get(port, "/metrics").await.1
}

async fn service_rows(port: u16) -> Vec<Value> {
    let mut levels = Vec::new();
    for level in ["total", "fund", "account", "symbol", "order"] {
        levels.push(get_json(port, &format!("/admin/pnl?level={level}")).await);
    }
    rows_of(levels, get_json(port, "/admin/lots").await)
}

/// A deterministic pseudo-random sequence.
struct Lcg(u64);

impl Lcg {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % n
    }
}

/// `orders` orders over four accounts in two funds and three symbols of both markets, each
/// acknowledged and filled at once, in the order reply receives the reports, with increasing
/// transaction times.
fn workload(orders: usize, seed: u64) -> Vec<EngineOutput> {
    let accounts = ["A0010000001", "A0010000002", "B0020000003", "B0020000004"];
    let symbols = [
        ("600519", 170_000i64, 2u8),
        ("000001", 1_200, 2),
        ("EURUSD", 108_000, 5),
    ];
    let mut rng = Lcg(seed);
    let mut seq = [0u64; 2];
    let mut out = Vec::with_capacity(orders * 2);
    for i in 0..orders {
        let account = accounts[rng.below(4) as usize];
        let (symbol, base, scale) = symbols[rng.below(3) as usize];
        let side = if rng.below(2) == 0 { Side::Buy } else { Side::Sell };
        let fx = symbol == "EURUSD";
        let qty = (1 + rng.below(10)) * if fx { 1_000 } else { 100 };
        let px = Price {
            mantissa: base + rng.below(50) as i64 - 25,
            scale,
        };
        let o = Order::new(account, 500_000 + i as u64, symbol, side, qty, DAY);
        let m = usize::from(!fx);
        // Tag 60 carries milliseconds.
        let t = T0_US + 2_000 * i as i64;
        seq[m] += 1;
        out.push(timed(o.new_ack(seq[m]), t));
        seq[m] += 1;
        out.push(timed(o.fill(seq[m], qty, &px.to_string(), qty), t + 1_000));
    }
    out
}

/// A stand-in reply: every report goes to the FIX log first, then to position on K14 unless its
/// breaker is open. reply_seq counts every report, copied or not.
struct FakeReply {
    ch: Arc<RedundantChannel<TcpTransport>>,
    log: std::io::BufWriter<std::fs::File>,
}

impl FakeReply {
    async fn new(port: u16, logs: &Path) -> Self {
        let dir = logs.join(LOG_DATE);
        std::fs::create_dir_all(&dir).unwrap();
        let log = std::io::BufWriter::new(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join(FIX_LOG_FILE))
                .unwrap(),
        );
        Self {
            ch: reply_channel(port).await,
            log,
        }
    }

    /// Report `i` of `reports`; copied to position when `copy`.
    async fn report(&mut self, reports: &[EngineOutput], i: usize, copy: bool) {
        let seq = i as u64 + 1;
        self.log
            .write_all(log_line(&reports[i], seq, T0_US + i as i64).as_bytes())
            .unwrap();
        self.log.flush().unwrap();
        if copy {
            self.ch.send(payload(&reports[i], seq, seq, false)).await.unwrap();
        }
    }

    async fn acked(&self, n: u64) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        while self.ch.last_acked() < n {
            assert!(
                tokio::time::Instant::now() < deadline,
                "position acknowledged {} of {n}",
                self.ch.last_acked()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// The reference: an engine booking every report in order, uninterrupted.
fn reference(dir: &Path, reports: &[EngineOutput]) -> (Rig, Engine) {
    let rig = Rig::new(dir);
    let mut e = rig.open();
    for (i, out) in reports.iter().enumerate() {
        let seq = i as u64 + 1;
        let report = decode::decode(frame(out, seq, seq, false), &DecodeCtx::default(), FillSource::Live).unwrap();
        e.ingest(report);
    }
    e.wal().fsync_if_dirty();
    (rig, e)
}

async fn until_fills(admin: u16, fills: u64, limit: Duration) -> Duration {
    let began = tokio::time::Instant::now();
    loop {
        let m = metrics(admin).await;
        if metric(&m, "fills_applied_total") >= fills {
            return began.elapsed();
        }
        assert!(
            began.elapsed() < limit,
            "position booked {} of {fills} fills",
            metric(&m, "fills_applied_total")
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ten_thousand_reports_behind_an_open_breaker_are_caught_up_without_a_restart() {
    const ORDERS: usize = 5_000;
    const INTERVAL_MS: u64 = 3_000;
    let reports = workload(ORDERS, 42);
    assert_eq!(reports.len(), 10_000);
    let dir = tempfile::tempdir().unwrap();
    let (ref_rig, r) = reference(&dir.path().join("ref"), &reports);

    let (intake, admin) = (free_port(), free_port());
    let clock = TestClock::at(T0);
    let cfg = service_config(dir.path(), intake, admin, INTERVAL_MS, true);
    let svc = Service::start(cfg, &clock);
    wait_ready(admin).await;
    let mut reply = FakeReply::new(intake, &dir.path().join("logs")).await;

    // 1..3,000 copied; 3,001..7,000 behind the open breaker; 7,001..8,000 copied again (the first
    // shows the gap); 8,001..10,000 behind the breaker until the end.
    for i in 0..3_000 {
        reply.report(&reports, i, true).await;
    }
    for i in 3_000..7_000 {
        reply.report(&reports, i, false).await;
    }
    for i in 7_000..8_000 {
        reply.report(&reports, i, true).await;
    }
    reply.acked(4_000).await;
    // Everything up to 8,000 is booked: the held report waited for the missed block.
    let m = metrics(admin).await;
    assert_eq!(metric(&m, "fills_applied_total"), 4_000, "{m}");
    assert!(metric(&m, "reconcile_gap_triggers_total") >= 1, "{m}");
    for i in 8_000..10_000 {
        reply.report(&reports, i, false).await;
    }
    // The periodic pass reads the end block back within the interval, without a restart.
    let took = until_fills(admin, ORDERS as u64, Duration::from_secs(60)).await;
    assert!(
        took < Duration::from_millis(INTERVAL_MS + 2_000),
        "caught up after {took:?}"
    );

    assert_eq!(
        service_rows(admin).await,
        engine_rows(&r),
        "the figures of an uninterrupted run"
    );
    let m = metrics(admin).await;
    assert_eq!(metric(&m, "fills_out_of_order_total"), 0, "{m}");
    assert_eq!(metric(&m, "fifo_recalcs_total"), 0, "{m}");
    assert_eq!(metric(&m, "fixlog_unrecoverable_total"), 0, "{m}");
    assert!(metric(&m, "reconcile_recovered_total") >= 6_000, "{m}");
    assert_eq!(metric(&m, "reconcile_gap_timeouts_total"), 0, "{m}");
    assert_eq!(metric(&m, "rollup_mismatch_total"), 0, "{m}");
    let status = get_json(admin, "/admin/reconcile").await;
    assert_eq!(status["enabled"], true);
    assert!(status["passes"].as_u64().unwrap() >= 2, "{status}");
    assert!(status["held"].is_null(), "{status}");
    svc.stop().await;

    // The FIFO matches, with their revisions, are those of the uninterrupted run.
    let mine = exported_matches(&dir.path().join("data"));
    let theirs = exported_matches(&ref_rig.cfg.position.data_dir);
    assert!(!theirs.is_empty());
    assert_eq!(mine, theirs);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn missed_reports_booked_after_later_ones_give_the_exec_id_order_result() {
    const ORDERS: usize = 60;
    let reports = workload(ORDERS, 7);
    let dir = tempfile::tempdir().unwrap();
    let (ref_rig, r) = reference(&dir.path().join("ref"), &reports);

    let (intake, admin) = (free_port(), free_port());
    let clock = TestClock::at(T0);
    // Gap hints off: a report after a gap is booked at once; the missed ones come with the first
    // periodic pass, after every later report was booked.
    let cfg = service_config(dir.path(), intake, admin, 3_000, false);
    let svc = Service::start(cfg, &clock);
    wait_ready(admin).await;
    let mut reply = FakeReply::new(intake, &dir.path().join("logs")).await;
    let missed = 40..60usize;
    for i in 0..reports.len() {
        reply.report(&reports, i, !missed.contains(&i)).await;
    }
    reply.acked((reports.len() - missed.len()) as u64).await;
    let m = metrics(admin).await;
    assert_eq!(
        metric(&m, "fills_applied_total"),
        ORDERS as u64 - 10,
        "the missed orders wait for the pass: {m}"
    );
    until_fills(admin, ORDERS as u64, Duration::from_secs(30)).await;
    let m = metrics(admin).await;
    assert!(metric(&m, "fills_out_of_order_total") >= 1, "{m}");
    assert!(metric(&m, "fifo_recalcs_total") >= 1, "{m}");
    assert_eq!(
        service_rows(admin).await,
        engine_rows(&r),
        "the figures of ExecID order"
    );
    svc.stop().await;
    let mine = exported_matches(&dir.path().join("data"));
    let theirs = exported_matches(&ref_rig.cfg.position.data_dir);
    assert_eq!(match_sets(&mine), match_sets(&theirs));
    assert!(
        mine.values().any(|(rev, _)| *rev > 0),
        "rebuilt tracks carry a new revision"
    );
}
