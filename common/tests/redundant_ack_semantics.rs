//! ACK semantics of `redundant_tcp_server`: HandshakeAck and CumulativeAck report
//! committed progress, shared across connections by channel.
//!
//! A TCP proxy between client and server can cut all connections to simulate
//! reconnects. The server process stays up, retaining sequencer and commit state.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use kunlun_common::redundant_channel::{
    run_reconnect_loop, AckModel, AckOutcome, RedundantChannel, RedundantConfig, RejectNotifier,
};
use kunlun_common::redundant_tcp_server::{InboundPayload, RedundantTcpServer};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch, Mutex};
use tokio::task::JoinHandle;

/// Proxy that opens an upstream link for each inbound connection and copies both
/// directions; `cut()` closes all current links.
struct Relay {
    addr: String,
    cut_tx: watch::Sender<u64>,
    _accept: JoinHandle<()>,
}

impl Relay {
    async fn start(upstream: String) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let (cut_tx, cut_rx) = watch::channel(0u64);
        let accept = tokio::spawn(async move {
            loop {
                let Ok((client, _)) = listener.accept().await else {
                    return;
                };
                let upstream = upstream.clone();
                let mut cut = cut_rx.clone();
                cut.borrow_and_update();
                tokio::spawn(async move {
                    let Ok(server) = TcpStream::connect(&upstream).await else {
                        return;
                    };
                    let (mut cr, mut cw) = client.into_split();
                    let (mut sr, mut sw) = server.into_split();
                    tokio::select! {
                        _ = tokio::io::copy(&mut cr, &mut sw) => {}
                        _ = tokio::io::copy(&mut sr, &mut cw) => {}
                        _ = cut.changed() => {}
                    }
                });
            }
        });
        Self {
            addr,
            cut_tx,
            _accept: accept,
        }
    }

    fn cut(&self) {
        self.cut_tx.send_modify(|v| *v += 1);
    }
}

fn client(addr: &str, slots: usize) -> Arc<RedundantChannel<TcpTransport>> {
    client_with(addr, slots, None)
}

fn client_with(
    addr: &str,
    slots: usize,
    notifier: Option<Arc<dyn RejectNotifier>>,
) -> Arc<RedundantChannel<TcpTransport>> {
    let cfg = RedundantConfig {
        channel_label: "ack_semantics".into(),
        slot_count: slots,
        ack_model: AckModel::Cumulative,
        client_role: "tester  ".into(),
        shard_id: SHARD_ID_NONE,
        reconnect_backoff_initial_us: 20_000,
        reconnect_backoff_max_us: 100_000,
        ..RedundantConfig::default()
    };
    RedundantChannel::new(
        ChannelId::new_v4(),
        Arc::new(TcpTransport::new(addr.to_string())),
        cfg,
        None,
        notifier,
    )
}

async fn wait_until(what: &str, timeout: Duration, mut cond: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + timeout;
    while !cond() {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn wait_up(ch: &Arc<RedundantChannel<TcpTransport>>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !ch.any_slot_up().await {
        assert!(tokio::time::Instant::now() < deadline, "client could not connect");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn recv(rx: &mut mpsc::Receiver<InboundPayload>) -> InboundPayload {
    tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("timed out waiting for server receipt")
        .expect("server closed")
}

/// Uncommitted frames at reconnect remain unacknowledged by the new HandshakeAck.
/// The client resends them, the server sequencer deduplicates them before business
/// processing, and progress reaches the new link only after commit.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reconnect_with_uncommitted_frames_keeps_them_in_client_outbox() {
    let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
    let server = RedundantTcpServer::bind("127.0.0.1:0", tx, 1, 5, "tester  ")
        .await
        .unwrap();
    let relay = Relay::start(server.local_addr().to_string()).await;
    let ch = client(&relay.addr, 1);
    tokio::spawn(run_reconnect_loop(ch.clone(), 0));
    wait_up(&ch).await;

    for i in 1..=3u8 {
        ch.send(Bytes::from(vec![i])).await.unwrap();
    }
    let mut held = Vec::new();
    for _ in 0..3 {
        held.push(recv(&mut rx).await);
    }
    // Commit 1 first; 2 and 3 remain in flight.
    held[0].committer.commit(held[0].seq).await.unwrap();
    wait_until("ACK advances to 1", Duration::from_secs(5), || ch.last_acked() == 1).await;

    // Reconnect: the new HandshakeAck may report only 1.
    let before = ch.link_up_count();
    relay.cut();
    wait_until("client reconnects", Duration::from_secs(10), || {
        ch.link_up_count() > before
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        ch.last_acked(),
        1,
        "HandshakeAck must not acknowledge uncommitted 2 and 3"
    );
    assert_eq!(ch.outbox_depth().await, 2, "client must retain 2 and 3 for resend");
    // The sequencer deduplicates resent 2 and 3 before business processing.
    assert!(
        tokio::time::timeout(Duration::from_millis(300), rx.recv())
            .await
            .is_err(),
        "resends must not reach business processing twice"
    );

    // A frame from the old link commits after reconnect; progress reaches the new link.
    held[2].committer.commit(held[2].seq).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(ch.last_acked(), 1, "ACK must not pass in-flight 2 when 3 commits first");
    held[1].committer.commit(held[1].seq).await.unwrap();
    wait_until("ACK advances to 3", Duration::from_secs(5), || ch.last_acked() == 3).await;
    assert_eq!(ch.outbox_depth().await, 0);

    // Later frames on the new link proceed normally.
    ch.send(Bytes::from_static(b"\x04")).await.unwrap();
    let m = recv(&mut rx).await;
    assert_eq!(m.seq, 4);
    m.committer.commit(m.seq).await.unwrap();
    wait_until("ACK advances to 4", Duration::from_secs(5), || ch.last_acked() == 4).await;
    server.shutdown().await;
}

/// A standby link joining later receives only committed progress in HandshakeAck.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn late_standby_handshake_reports_committed_progress_only() {
    let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
    let server = RedundantTcpServer::bind("127.0.0.1:0", tx, 1, 5, "tester  ")
        .await
        .unwrap();
    let ch = client(&server.local_addr().to_string(), 2);
    tokio::spawn(run_reconnect_loop(ch.clone(), 0));
    wait_up(&ch).await;
    for i in 1..=2u8 {
        ch.send(Bytes::from(vec![i])).await.unwrap();
    }
    let a = recv(&mut rx).await;
    let b = recv(&mut rx).await;
    // Standby connects after frames are received but before commit.
    let before = ch.link_up_count();
    tokio::spawn(run_reconnect_loop(ch.clone(), 1));
    wait_until("standby connects", Duration::from_secs(10), || {
        ch.link_up_count() > before
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        ch.last_acked(),
        0,
        "standby HandshakeAck must not report received but uncommitted sequences"
    );
    a.committer.commit(a.seq).await.unwrap();
    b.committer.commit(b.seq).await.unwrap();
    wait_until("ACK advances to 2", Duration::from_secs(5), || ch.last_acked() == 2).await;
    server.shutdown().await;
}

/// Sending returns the assigned sequence; a confirmation ticket completes when
/// ACK covers it, and watches notify ACK progress and link establishment.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn send_returns_seq_and_ack_ticket_resolves_on_commit() {
    let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
    let server = RedundantTcpServer::bind("127.0.0.1:0", tx, 1, 5, "tester  ")
        .await
        .unwrap();
    let ch = client(&server.local_addr().to_string(), 1);
    let mut link_up = ch.subscribe_link_up();
    tokio::spawn(run_reconnect_loop(ch.clone(), 0));
    tokio::time::timeout(Duration::from_secs(10), link_up.changed())
        .await
        .expect("timed out waiting for link-up event")
        .unwrap();
    wait_up(&ch).await;

    let mut acked = ch.subscribe_acked();
    assert_eq!(ch.send(Bytes::from_static(b"a")).await.unwrap(), 1);
    let mut ticket = ch.send_with_ack(Bytes::from_static(b"b")).await.unwrap();
    assert_eq!(ticket.seq(), 2);
    let first = recv(&mut rx).await;
    let second = recv(&mut rx).await;
    first.committer.commit(first.seq).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), acked.wait_for(|v| *v >= 1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ticket.try_outcome(), None, "sequence 2 has not committed");
    second.committer.commit(second.seq).await.unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), ticket).await.unwrap(),
        AckOutcome::Acked
    );
    assert_eq!(*acked.borrow_and_update(), 2);
    server.shutdown().await;
}

#[derive(Default)]
struct RejectLog {
    rejected: Mutex<Vec<(u64, Option<Bytes>, String)>>,
    seen: AtomicBool,
}

#[async_trait::async_trait]
impl RejectNotifier for RejectLog {
    async fn on_reject(&self, seq: u64, payload: Option<Bytes>, reason: String) {
        self.rejected.lock().await.push((seq, payload, reason));
        self.seen.store(true, Ordering::SeqCst);
    }

    async fn on_dropped(&self, _seq: u64, _payload: Bytes, _reason: &str) {}
}

/// On business rejection, the client receives the original payload and reason;
/// its ticket is rejected while later sequences proceed normally.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn business_reject_reaches_client_before_ack() {
    let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
    let server = RedundantTcpServer::bind("127.0.0.1:0", tx, 1, 5, "tester  ")
        .await
        .unwrap();
    let log = Arc::new(RejectLog::default());
    let ch = client_with(&server.local_addr().to_string(), 1, Some(log.clone()));
    tokio::spawn(run_reconnect_loop(ch.clone(), 0));
    wait_up(&ch).await;

    let ticket = ch.send_with_ack(Bytes::from_static(b"bad")).await.unwrap();
    let m = recv(&mut rx).await;
    m.committer.reject(m.seq, "K5002 unknown_market test").await.unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), ticket).await.unwrap(),
        AckOutcome::Rejected
    );
    wait_until("on_reject called", Duration::from_secs(5), || {
        log.seen.load(Ordering::SeqCst)
    })
    .await;
    let rejected = log.rejected.lock().await.clone();
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected[0].0, 1);
    assert_eq!(rejected[0].1.as_deref(), Some(&b"bad"[..]));
    assert!(rejected[0].2.starts_with("K5002"));

    ch.send(Bytes::from_static(b"ok")).await.unwrap();
    let m = recv(&mut rx).await;
    m.committer.commit(m.seq).await.unwrap();
    wait_until("ACK advances to 2", Duration::from_secs(5), || ch.last_acked() == 2).await;
    server.shutdown().await;
}

/// Shutdown closes links and releases the port; a new server can bind there and
/// receive the client's unacknowledged frames on resend.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_closes_connections_and_new_server_receives_replay() {
    let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
    let server = RedundantTcpServer::bind("127.0.0.1:0", tx, 1, 5, "tester  ")
        .await
        .unwrap();
    let addr = server.local_addr().to_string();
    let ch = client(&addr, 1);
    tokio::spawn(run_reconnect_loop(ch.clone(), 0));
    wait_up(&ch).await;
    ch.send(Bytes::from_static(b"x")).await.unwrap();
    let _held = recv(&mut rx).await;
    server.shutdown().await;
    wait_until("client detects disconnect", Duration::from_secs(10), || {
        all_slots_down(&ch)
    })
    .await;

    let (tx2, mut rx2) = mpsc::channel::<InboundPayload>(64);
    let server2 = RedundantTcpServer::bind(&addr, tx2, 1, 5, "tester  ").await.unwrap();
    let replayed = recv(&mut rx2).await;
    assert_eq!(
        &replayed.payload[..],
        b"x",
        "unacknowledged frame must be resent to the new server"
    );
    replayed.committer.commit(replayed.seq).await.unwrap();
    wait_until("ack", Duration::from_secs(5), || ch.last_acked() >= 1).await;
    server2.shutdown().await;
}

/// Adapt an asynchronous query to a synchronous predicate required by `wait_until`.
fn all_slots_down(ch: &Arc<RedundantChannel<TcpTransport>>) -> bool {
    let ch = ch.clone();
    !tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(async move { ch.any_slot_up().await }))
}
