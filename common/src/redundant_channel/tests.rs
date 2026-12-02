use super::*;
use crate::uds_mux_protocol::{role_label, ChannelId, FrameKind, HandshakeAckFrame};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use bytes::Bytes;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio::sync::Mutex as TokioMutex;

// ---------- MockTransport (for tests) ----------

struct MockTransport {
    label: String,
}

#[async_trait]
impl Transport for MockTransport {
    type Stream = tokio::io::DuplexStream;
    async fn connect(&self) -> Result<Self::Stream> {
        Err(anyhow!(
            "MockTransport is never called via connect (tests install_slot directly)"
        ))
    }
    fn peer_label(&self) -> &str {
        &self.label
    }
}

fn make_channel(
    ack_model: AckModel,
    slot_count: usize,
    high_water_bytes: usize,
) -> Arc<RedundantChannel<MockTransport>> {
    let cfg = RedundantConfig {
        channel_label: "test".to_string(),
        slot_count,
        ack_model,
        outbox_high_water_bytes: high_water_bytes,
        outbox_deadline_ms: 30_000,
        heartbeat_interval_ms: 500,
        heartbeat_timeout_ms: 1500,
        heartbeat_miss_threshold: 3,
        reconnect_backoff_initial_us: 100_000,
        reconnect_backoff_max_us: 10_000_000,
        writer_mpsc_capacity: 512,
        client_role: "test".to_string(),
        shard_id: 0,
        keep_sending_on_seq_desync: true,
        seq_rebase_resend_sent_frames: false,
        seq_rebase_resend_same_link_frames: true,
        seq_rebase_min_interval_ms: 500,
        seq_rebase_max_per_min: 12,
    };
    let transport = Arc::new(MockTransport {
        label: "mock".to_string(),
    });
    RedundantChannel::new(ChannelId::new_v4(), transport, cfg, None, None)
}

/// Same as [`make_channel`], but lets you specify the desync-handling keys.
///
/// The rebase path and the degrade path are mutually exclusive and react to the same
/// NACK set completely differently; when testing one of them you must explicitly
/// disable the other, otherwise you test the defaults instead of the path under test.
fn make_channel_desync(
    ack_model: AckModel,
    keep_sending: bool,
    resend_sent_frames: bool,
    min_interval_ms: u64,
) -> Arc<RedundantChannel<MockTransport>> {
    let cfg = RedundantConfig {
        channel_label: "test".to_string(),
        slot_count: 2,
        ack_model,
        outbox_high_water_bytes: 1024 * 1024,
        keep_sending_on_seq_desync: keep_sending,
        seq_rebase_resend_sent_frames: resend_sent_frames,
        seq_rebase_min_interval_ms: min_interval_ms,
        ..Default::default()
    };
    let transport = Arc::new(MockTransport {
        label: "mock".to_string(),
    });
    RedundantChannel::new(ChannelId::new_v4(), transport, cfg, None, None)
}

/// Installs an mpsc on the given slot and returns the receiver so the test can assert what arrived
async fn install_slot(channel: &Arc<RedundantChannel<MockTransport>>, idx: usize) -> mpsc::Receiver<OutboundFrame> {
    install_slot_linked(channel, idx).await.0
}

/// Same as [`install_slot`], but also returns this connection's identity tag.
///
/// Reinstalling the same slot yields a different tag, so "reconnect after disconnect"
/// is a genuine second connection in tests just as on the production path, which is
/// what makes the rebase same-link check verifiable.
async fn install_slot_linked(
    channel: &Arc<RedundantChannel<MockTransport>>,
    idx: usize,
) -> (mpsc::Receiver<OutboundFrame>, LinkTag) {
    let (tx, rx) = mpsc::channel::<OutboundFrame>(1024);
    let link = channel.install_slot_for_test(idx, tx).await;
    (rx, link)
}

// 1. send_basic_cumulative_ack
#[tokio::test]
async fn send_basic_cumulative_ack() {
    let ch = make_channel(AckModel::Cumulative, 2, 1024 * 1024);
    let _rx0 = install_slot(&ch, 0).await;

    for _ in 0..10 {
        ch.send(Bytes::from_static(b"x")).await.unwrap();
    }
    assert_eq!(ch.outbox_depth().await, 10);
    ch.handle_server_ack(10).await;
    assert_eq!(ch.outbox_depth().await, 0);
}

// 2. send_basic_resend — uses a real sleep with a short retention to avoid
// std::Instant drifting out of sync with the tokio paused clock
#[tokio::test]
async fn send_basic_resend() {
    let ch = make_channel(AckModel::Resend { retention_ms: 50 }, 2, 1024 * 1024);
    let _rx0 = install_slot(&ch, 0).await;
    for _ in 0..10 {
        ch.send(Bytes::from_static(b"x")).await.unwrap();
    }
    assert_eq!(ch.outbox_depth().await, 10);
    // Eviction ticks within retention should have no effect.
    ch.run_outbox_evict_tick().await;
    assert_eq!(ch.outbox_depth().await, 10);
    tokio::time::sleep(Duration::from_millis(120)).await;
    ch.run_outbox_evict_tick().await;
    assert_eq!(ch.outbox_depth().await, 0);
}

// 3. failover_replay_full_outbox
#[tokio::test]
async fn failover_replay_full_outbox() {
    let ch = make_channel(AckModel::Cumulative, 2, 1024 * 1024);
    let mut rx0 = install_slot(&ch, 0).await;
    let mut rx1 = install_slot(&ch, 1).await;

    for _ in 0..50 {
        ch.send(Bytes::from_static(b"y")).await.unwrap();
    }
    // Acknowledge the first 20 entries.
    ch.handle_server_ack(20).await;
    // Active slot zero receives 50 entries buffered in mpsc.
    for _ in 0..50 {
        let _ = rx0.recv().await.unwrap();
    }

    // kill active, failover
    ch.kill_slot_for_test(0, "test_kill").await;
    ch.failover_active().await.unwrap();
    assert_eq!(ch.active_idx_for_test(), 1);

    // Standby should receive 30 entries, sequences 21 through 50.
    let mut got = Vec::new();
    for _ in 0..30 {
        got.push(rx1.recv().await.unwrap().seq);
    }
    assert_eq!(got, (21u64..=50).collect::<Vec<_>>());
}

// 4. failover_replay_zero_pending
#[tokio::test]
async fn failover_replay_zero_pending() {
    let ch = make_channel(AckModel::Cumulative, 2, 1024);
    let _rx0 = install_slot(&ch, 0).await;
    let mut rx1 = install_slot(&ch, 1).await;

    ch.kill_slot_for_test(0, "k").await;
    ch.failover_active().await.unwrap();
    assert_eq!(ch.active_idx_for_test(), 1);
    // Standby should receive no frames.
    assert!(
        tokio::time::timeout(Duration::from_millis(50), rx1.recv())
            .await
            .is_err(),
        "an empty outbox should replay no frames"
    );
}

// ever_up starts false and remains true after a slot has been Up, even after disconnect.
#[tokio::test]
async fn ever_up_false_until_slot_up_then_sticky_true() {
    let ch = make_channel(AckModel::Cumulative, 2, 1024);
    assert!(
        !ch.ever_up(),
        "a new channel has never connected, so ever_up should be false"
    );

    let _rx = install_slot(&ch, 0).await;
    assert!(ch.ever_up(), "ever_up should be true after a slot becomes Up");

    ch.kill_slot_for_test(0, "k").await;
    assert!(ch.ever_up(), "ever_up should remain true after disconnect");
}

// startup_quiet distinguishes initial startup from a disconnect after a successful link.
#[tokio::test]
async fn startup_quiet_true_before_ever_up_then_sticky_false() {
    let ch = make_channel(AckModel::Cumulative, 2, 1024);
    // A new channel within startup grace is in the quiet startup window.
    assert!(ch.startup_quiet(), "new channel should be in the quiet startup window");

    // A slot becoming Up sets ever_up and ends the quiet window.
    let _rx = install_slot(&ch, 0).await;
    assert!(
        !ch.startup_quiet(),
        "previously connected channel should leave the quiet startup window"
    );

    // A later disconnect remains a real fault, outside startup grace.
    ch.kill_slot_for_test(0, "k").await;
    assert!(
        !ch.startup_quiet(),
        "disconnect after a successful link should not restore startup quiet"
    );
}

// 5. cumulative_ack_evicts_outbox
#[tokio::test]
async fn cumulative_ack_evicts_outbox() {
    let ch = make_channel(AckModel::Cumulative, 2, 1024 * 1024);
    let _rx0 = install_slot(&ch, 0).await;
    for _ in 0..100 {
        ch.send(Bytes::from_static(b"z")).await.unwrap();
    }
    ch.handle_server_ack(30).await;
    assert_eq!(ch.outbox_depth().await, 70);
    ch.handle_server_ack(70).await;
    assert_eq!(ch.outbox_depth().await, 30);
    ch.handle_server_ack(100).await;
    assert_eq!(ch.outbox_depth().await, 0);
}

// 6. resend_nack_lookup_hit
//
// After Nack, resend every entry from min(missing) through outbox_max, not
// only the listed gaps. The server drops the high sequence that exposed the
// gap; omitting it would leave the channel stuck one sequence behind.
#[tokio::test]
async fn resend_nack_lookup_hit() {
    let ch = make_channel(AckModel::Resend { retention_ms: 30_000 }, 2, 1024 * 1024);
    let mut rx0 = install_slot(&ch, 0).await;
    for _ in 0..10 {
        ch.send(Bytes::from_static(b"a")).await.unwrap();
    }
    // Drain the initial ten sends.
    for _ in 0..10 {
        let _ = rx0.recv().await.unwrap();
    }
    ch.handle_server_nack(&[5, 7, 9], None).await.unwrap();
    // min(missing)=5; resend six entries, sequences 5 through 10, in order.
    let mut seqs = Vec::new();
    for _ in 0..6 {
        seqs.push(rx0.recv().await.unwrap().seq);
    }
    assert_eq!(seqs, vec![5, 6, 7, 8, 9, 10]);
}

// 7. resend_nack_lookup_evicted
#[tokio::test]
async fn resend_nack_lookup_evicted() {
    let ch = make_channel(AckModel::Resend { retention_ms: 50 }, 2, 1024 * 1024);
    let _rx0 = install_slot(&ch, 0).await;
    for _ in 0..5 {
        ch.send(Bytes::from_static(b"a")).await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(120)).await;
    ch.run_outbox_evict_tick().await;
    // The outbox is empty; NACK has no matching entries.
    ch.handle_server_nack(&[3], None).await.unwrap();
    assert_eq!(ch.metrics.nack_evicted_total.load(Ordering::Relaxed), 1);
}

// 8. resend_reject_notifies_business
#[tokio::test]
async fn resend_reject_notifies_business() {
    struct Notify {
        captured: Arc<TokioMutex<Vec<(u64, String)>>>,
    }
    #[async_trait]
    impl RejectNotifier for Notify {
        async fn on_reject(&self, seq: u64, _payload: Option<Bytes>, reason: String) {
            self.captured.lock().await.push((seq, reason));
        }
        async fn on_dropped(&self, _seq: u64, _payload: Bytes, _reason: &str) {}
    }
    let captured = Arc::new(TokioMutex::new(Vec::new()));
    let notifier: Arc<dyn RejectNotifier> = Arc::new(Notify {
        captured: captured.clone(),
    });
    let cfg = RedundantConfig {
        channel_label: "t".to_string(),
        slot_count: 1,
        ack_model: AckModel::Resend { retention_ms: 30_000 },
        ..Default::default()
    };
    let transport = Arc::new(MockTransport { label: "m".to_string() });
    let ch = RedundantChannel::new(ChannelId::new_v4(), transport, cfg, None, Some(notifier));
    ch.handle_server_reject(42, "INVALID_QTY".to_string(), LinkTag { slot_idx: 0, gen: 1 })
        .await;
    let g = captured.lock().await;
    assert_eq!(g.len(), 1);
    assert_eq!(g[0].0, 42);
    assert_eq!(g[0].1, "INVALID_QTY");
}

// 9. handshake_resync_drops_acked_seqs
#[tokio::test]
async fn handshake_resync_drops_acked_seqs() {
    let ch = make_channel(AckModel::Cumulative, 2, 1024 * 1024);
    let _rx0 = install_slot(&ch, 0).await;
    for _ in 0..100 {
        ch.send(Bytes::from_static(b"b")).await.unwrap();
    }
    let role = role_label("t");
    let ack = HandshakeAckFrame {
        channel_id: ch.channel_id,
        server_last_acked: 60,
        server_role: role,
        status: crate::uds_mux_protocol::HANDSHAKE_STATUS_OK,
        err: vec![],
    };
    ch.handle_handshake_ack(&ack).await.unwrap();
    assert_eq!(ch.outbox_depth().await, 40);
    assert_eq!(ch.last_acked(), 60);
}

// 10. handshake_status_reject_returns_err
#[tokio::test]
async fn handshake_status_reject_returns_err() {
    let ch = make_channel(AckModel::Cumulative, 2, 1024 * 1024);
    let role = role_label("t");
    let ack = HandshakeAckFrame {
        channel_id: ch.channel_id,
        server_last_acked: 0,
        server_role: role,
        status: crate::uds_mux_protocol::HANDSHAKE_STATUS_REJECT,
        err: b"channel_in_use".to_vec(),
    };
    assert!(ch.handle_handshake_ack(&ack).await.is_err());
}

// 11. heartbeat_timeout_marks_down tests slot removal marking Down; the
// heartbeat task handles real timeouts as the reader receives ACKs.
#[tokio::test]
async fn heartbeat_timeout_marks_down() {
    let ch = make_channel(AckModel::Cumulative, 2, 1024);
    let _rx0 = install_slot(&ch, 0).await;
    ch.kill_slot_for_test(0, "hb_timeout").await;
    let snap = ch.snapshot().await;
    assert!(snap.slots[0].state.is_down());
}

// 12. outbox_high_water_blocks_send
#[tokio::test]
async fn outbox_high_water_blocks_send() {
    // With high water at 1,024 bytes and 600-byte entries, the second push blocks until ACK.
    let ch = make_channel(AckModel::Cumulative, 2, 1024);
    let _rx0 = install_slot(&ch, 0).await;
    let payload = Bytes::from(vec![0u8; 600]);
    ch.send(payload.clone()).await.unwrap();

    let ch2 = ch.clone();
    let p2 = payload.clone();
    let h = tokio::spawn(async move {
        ch2.send(p2).await.unwrap();
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!h.is_finished(), "the second entry should block on backpressure");
    // Advance ACK to release outbox capacity.
    ch.handle_server_ack(1).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    h.await.unwrap();
}

// 13. outbox_deadline_triggers_fallback
#[tokio::test]
async fn outbox_deadline_triggers_fallback() {
    struct Fb {
        captured: Arc<TokioMutex<Vec<(u64, usize)>>>,
    }
    #[async_trait]
    impl HttpFallback for Fb {
        async fn drain_one(&self, seq: u64, payload: Bytes) -> Result<()> {
            self.captured.lock().await.push((seq, payload.len()));
            Ok(())
        }
    }
    let captured = Arc::new(TokioMutex::new(Vec::new()));
    let fb: Arc<dyn HttpFallback> = Arc::new(Fb {
        captured: captured.clone(),
    });
    let cfg = RedundantConfig {
        channel_label: "t".to_string(),
        slot_count: 2,
        ack_model: AckModel::Cumulative,
        outbox_high_water_bytes: 1024 * 1024,
        outbox_deadline_ms: 50,
        ..Default::default()
    };
    let transport = Arc::new(MockTransport { label: "m".to_string() });
    let ch = RedundantChannel::new(ChannelId::new_v4(), transport, cfg, Some(fb), None);
    let _rx0 = install_slot(&ch, 0).await;
    for _ in 0..3 {
        ch.send(Bytes::from_static(b"X")).await.unwrap();
    }
    ch.kill_slot_for_test(0, "down").await;
    let down_since = Instant::now();
    tokio::time::sleep(Duration::from_millis(120)).await;
    let triggered = ch.maybe_trigger_fallback(Some(down_since)).await;
    assert!(triggered);
    let g = captured.lock().await;
    assert_eq!(g.len(), 3);
}

// 14. fallback_drain_in_seq_order
#[tokio::test]
async fn fallback_drain_in_seq_order() {
    struct Fb {
        order: Arc<TokioMutex<Vec<u64>>>,
    }
    #[async_trait]
    impl HttpFallback for Fb {
        async fn drain_one(&self, seq: u64, _payload: Bytes) -> Result<()> {
            self.order.lock().await.push(seq);
            Ok(())
        }
    }
    let order = Arc::new(TokioMutex::new(Vec::new()));
    let fb: Arc<dyn HttpFallback> = Arc::new(Fb { order: order.clone() });
    let cfg = RedundantConfig {
        channel_label: "t".to_string(),
        slot_count: 1,
        ack_model: AckModel::Cumulative,
        outbox_high_water_bytes: 1024 * 1024,
        outbox_deadline_ms: 50,
        ..Default::default()
    };
    let transport = Arc::new(MockTransport { label: "m".to_string() });
    let ch = RedundantChannel::new(ChannelId::new_v4(), transport, cfg, Some(fb), None);
    let _rx0 = install_slot(&ch, 0).await;
    for _ in 0..3 {
        ch.send(Bytes::from_static(b"a")).await.unwrap();
    }
    ch.kill_slot_for_test(0, "x").await;
    let down_since = Instant::now();
    tokio::time::sleep(Duration::from_millis(120)).await;
    ch.maybe_trigger_fallback(Some(down_since)).await;
    let g = order.lock().await;
    assert_eq!(*g, vec![1u64, 2, 3]);
}

// 15. wire_does_not_recover_after_fallback
#[tokio::test]
async fn wire_does_not_recover_after_fallback() {
    struct Fb {
        calls: Arc<TokioMutex<u64>>,
    }
    #[async_trait]
    impl HttpFallback for Fb {
        async fn drain_one(&self, _seq: u64, _payload: Bytes) -> Result<()> {
            *self.calls.lock().await += 1;
            Ok(())
        }
    }
    let calls = Arc::new(TokioMutex::new(0u64));
    let fb: Arc<dyn HttpFallback> = Arc::new(Fb { calls: calls.clone() });
    let cfg = RedundantConfig {
        channel_label: "t".to_string(),
        slot_count: 1,
        ack_model: AckModel::Cumulative,
        outbox_high_water_bytes: 1024 * 1024,
        outbox_deadline_ms: 50,
        ..Default::default()
    };
    let transport = Arc::new(MockTransport { label: "m".to_string() });
    let ch = RedundantChannel::new(ChannelId::new_v4(), transport, cfg, Some(fb), None);
    let _rx0 = install_slot(&ch, 0).await;
    ch.send(Bytes::from_static(b"q")).await.unwrap();
    ch.kill_slot_for_test(0, "down").await;
    let down_since = Instant::now();
    tokio::time::sleep(Duration::from_millis(120)).await;
    ch.maybe_trigger_fallback(Some(down_since)).await;
    let _rx1 = install_slot(&ch, 0).await;
    ch.send(Bytes::from_static(b"r")).await.unwrap();
    let n = *calls.lock().await;
    assert_eq!(
        n, 2,
        "drain_one should include one initial entry and one send_via_http entry"
    );
    let snap = ch.snapshot().await;
    assert_eq!(snap.fallback_state, FallbackState::Http);
}

// 16. mux_encode_decode_roundtrip_all_kinds
#[tokio::test]
async fn mux_encode_decode_roundtrip_all_kinds() {
    use crate::uds_mux_protocol::*;
    let cid = ChannelId::new_v4();
    let role = role_label("x");

    let cases: Vec<Vec<u8>> = vec![
        encode_request(0x02, cid, 1, b"abc"),
        encode_process_reply(cid, 1, STATUS_OK, &[]),
        encode_cumulative_ack(cid, 100),
        encode_handshake(cid, 0, role, 0),
        encode_handshake_ack(cid, 0, role, HANDSHAKE_STATUS_OK, &[]).unwrap(),
        encode_heartbeat(FrameKind::Heartbeat, 1, 0).unwrap(),
        encode_heartbeat(FrameKind::HeartbeatAck, 1, 2).unwrap(),
        encode_nack(cid, &[1, 2, 3]).unwrap(),
        encode_reject(cid, 5, "REASON").unwrap(),
    ];
    for bytes in cases {
        let mut r = &bytes[..];
        let f = read_any_frame(&mut r).await.unwrap().unwrap();
        // Check that decoding succeeds; uds_mux_protocol tests compare content.
        drop(f);
    }
}

// 17. envelope_encode_decode_roundtrip
#[tokio::test]
async fn envelope_encode_decode_roundtrip() {
    use crate::redundant_envelope_tcp::*;
    let cid = ChannelId::new_v4();
    let frame = EnvelopeFrame {
        kind: FrameKind::Request,
        channel_id: Some(cid),
        seq: 99,
        payload: vec![1, 2, 3],
    };
    let bytes = frame.encode().unwrap();
    let mut r = &bytes[..];
    let decoded = read_envelope(&mut r).await.unwrap().unwrap();
    assert_eq!(decoded, frame);
}

// 17b. concurrent_send_wire_order_matches_seq_order
//
// When tasks call `send()` concurrently, write_order_lock keeps mpsc enqueue
// order aligned with sequence assignment, so wire frame sequences increase.
//
// Without the lock, awaits between seq.fetch_add, outbox.push, and tx.send
// could interleave tasks and enqueue nonmonotonic sequences, triggering
// server Gap classification and a NACK storm.
//
// Drain rx0 concurrently and verify ordering as entries arrive. Otherwise
// 6,400 sends would exceed mpsc capacity of 1,024 and deadlock.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_send_wire_order_matches_seq_order() {
    let ch = make_channel(AckModel::Cumulative, 2, 1024 * 1024);
    let mut rx0 = install_slot(&ch, 0).await;

    let task_n = 64usize;
    let per_task = 100usize;
    let total = task_n * per_task;

    // Verify strictly increasing sequences while draining, before all sends
    // finish, to avoid sender backpressure deadlock.
    let drain_handle = tokio::spawn(async move {
        let mut prev_seq: u64 = 0;
        for _ in 0..total {
            let f = rx0.recv().await.expect("mpsc should remain open");
            assert!(
                f.seq > prev_seq,
                "concurrent send enqueue order changed: prev_seq={prev_seq} got seq={}",
                f.seq
            );
            prev_seq = f.seq;
        }
        prev_seq
    });

    let mut handles = Vec::with_capacity(task_n);
    for _ in 0..task_n {
        let ch_clone = Arc::clone(&ch);
        handles.push(tokio::spawn(async move {
            for _ in 0..per_task {
                ch_clone.send(Bytes::from_static(b"x")).await.unwrap();
            }
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
    let last_seq = drain_handle.await.unwrap();
    assert_eq!(last_seq, total as u64, "final sequence should equal total sends");
}

// 17c. nack_resend_does_not_interleave_with_concurrent_send
//
// While handle_server_nack replays outbox [N..M], another task calls send().
// Both hold write_order_lock, so the replay block cannot interleave with a
// new send. It may fall between any two sends or before or after all sends.
//
// Replay contiguity is the invariant, not a fixed total. Each send locks
// separately, so replay may snapshot additional new sequences, yielding
// 101..=151 frames. At most two monotonic runs express contiguity.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nack_resend_does_not_interleave_with_concurrent_send() {
    let ch = make_channel(AckModel::Cumulative, 2, 1024 * 1024);
    let mut rx0 = install_slot(&ch, 0).await;

    // Send 100 entries first to populate the outbox for NACK replay.
    for _ in 0..100 {
        ch.send(Bytes::from_static(b"a")).await.unwrap();
    }
    // Drain mpsc to simulate frames written to the wire.
    for _ in 0..100 {
        rx0.recv().await.unwrap();
    }

    // Concurrently replay from NACK [50] and send 50 new entries.
    let ch_nack = Arc::clone(&ch);
    let nack_handle = tokio::spawn(async move {
        ch_nack.handle_server_nack(&[50], None).await.unwrap();
    });
    let ch_send = Arc::clone(&ch);
    let send_handle = tokio::spawn(async move {
        for _ in 0..50 {
            ch_send.send(Bytes::from_static(b"b")).await.unwrap();
        }
    });
    nack_handle.await.unwrap();
    send_handle.await.unwrap();

    // mpsc contains at least 51 replayed entries (50..=100) and 50 new sends
    // (101..=150). Replay itself remains contiguous regardless of lock order.
    let mut seqs = Vec::new();
    while let Ok(Some(f)) = tokio::time::timeout(Duration::from_millis(200), rx0.recv()).await {
        seqs.push(f.seq);
    }
    // Replay may begin between any two sends. Its snapshot can include k new
    // sequences already sent (k in 0..=50), for 101+k total frames.
    assert!(
        seqs.len() >= 101 && seqs.len() <= 151,
        "expected 101..=151 frames (51+k replayed plus 50 new), got {}: {seqs:?}",
        seqs.len()
    );
    // All 50 new sends must appear on the wire.
    for expect in 101..=150u64 {
        assert!(seqs.contains(&expect), "new send seq={expect} is missing: {seqs:?}");
    }
    // Either replay precedes new sends or vice versa. Each block increases
    // internally, though the combined sequence may not. At most two monotonic
    // runs prove that replay and new sends did not interleave.
    let mut runs = 1usize;
    for w in seqs.windows(2) {
        if w[1] < w[0] {
            runs += 1;
        }
    }
    assert!(
        runs <= 2,
        "NACK replay and concurrent sends interleaved: {} monotonic runs: {seqs:?}",
        runs
    );
}

// 18. sequencer_classify_process_dedup_gap
//
// The Process branch atomically advances last_seen_seq. After classify(6),
// the next expected sequence is 7.
#[test]
fn sequencer_classify_process_dedup_gap() {
    let seq = ChannelSequencer::new(ChannelId::new_v4());
    seq.commit(5);
    assert_eq!(seq.classify(6), SequencerDecision::Process);
    // classify(6) has advanced last_seen_seq to 6.
    assert_eq!(seq.last_seen_seq.load(Ordering::Acquire), 6);
    assert_eq!(seq.classify(3), SequencerDecision::Dedup);
    assert_eq!(seq.classify(8), SequencerDecision::Gap { expected: 7 });
    // Consecutive Process decisions advance monotonically.
    assert_eq!(seq.classify(7), SequencerDecision::Process);
    assert_eq!(seq.last_seen_seq.load(Ordering::Acquire), 7);
}

// 18b. sequencer_classify_advances_without_commit
//
// A fast reader can classify consecutive frames as Process before any worker
// commit; they must not be mistaken for gaps.
#[test]
fn sequencer_classify_advances_without_commit() {
    let seq = ChannelSequencer::new(ChannelId::new_v4());
    for s in 1..=100u64 {
        assert_eq!(
            seq.classify(s),
            SequencerDecision::Process,
            "seq={s} should be Process even without commit"
        );
    }
    assert_eq!(seq.last_seen_seq.load(Ordering::Acquire), 100);
}

// 19. shard_for_deterministic calls the sharding module directly.
#[test]
fn shard_for_deterministic_in_channel_tests() {
    let key = "F227325013-9876543";
    let a = crate::sharding::shard_for(key, 4);
    for _ in 0..50 {
        assert_eq!(crate::sharding::shard_for(key, 4), a);
    }
}

// 20. shard_for_distribution
#[test]
fn shard_for_distribution_in_channel_tests() {
    let mut counts = [0usize; 4];
    for i in 0..1000 {
        let k = format!("ACC{:07}", i);
        counts[crate::sharding::shard_for(&k, 4)] += 1;
    }
    for c in counts {
        assert!((200..=300).contains(&c), "shard distribution is uneven: {:?}", counts);
    }
}

// ---------- Sequence desynchronization and lock wait limits ----------

/// Build a channel whose outbox floor is 6: send ten entries and ACK the first five.
///
/// The default takes the degraded path (`keep_sending_on_seq_desync = false`)
/// for reset-budget tests. Rebase tests opt in through [`channel_with_outbox_floor_6_cfg`].
async fn channel_with_outbox_floor_6() -> (Arc<RedundantChannel<MockTransport>>, mpsc::Receiver<OutboundFrame>) {
    channel_with_outbox_floor_6_cfg(false, 500).await
}

async fn channel_with_outbox_floor_6_cfg(
    keep_sending: bool,
    min_interval_ms: u64,
) -> (Arc<RedundantChannel<MockTransport>>, mpsc::Receiver<OutboundFrame>) {
    let ch = make_channel_desync(
        AckModel::Resend { retention_ms: 30_000 },
        keep_sending,
        false,
        min_interval_ms,
    );
    let mut rx0 = install_slot(&ch, 0).await;
    for _ in 0..10 {
        ch.send(Bytes::from_static(b"a")).await.unwrap();
    }
    for _ in 0..10 {
        let _ = rx0.recv().await.unwrap();
    }
    // Outbox retains sequences 6 through 10.
    ch.handle_server_ack(5).await;
    (ch, rx0)
}

// 21. Missing sequences entirely below the outbox floor mean desynchronization; resend nothing.
//
// Resending here would trigger another NACK and sustain a livelock.
#[tokio::test]
async fn unsatisfiable_nack_requests_resync_and_skips_resend() {
    let (ch, mut rx0) = channel_with_outbox_floor_6().await;

    ch.handle_server_nack(&[1, 2, 3, 4, 5], None).await.unwrap();

    assert_eq!(ch.metrics.nack_unsatisfiable_total.load(Ordering::Relaxed), 1);
    assert_eq!(ch.metrics.resync_requested_total.load(Ordering::Relaxed), 1);
    // No frame was resent.
    assert!(rx0.try_recv().is_err(), "desynchronized channel must not resend frames");
    // Reset budget remains, so do not enter degraded mode.
    assert!(!ch.is_link_degraded());
    // Take semantics trigger one disconnect only.
    assert!(ch.take_resync_request());
    assert!(!ch.take_resync_request());
}

// 22. After reset budget is exhausted, degraded mode rejects sends requiring sequence guarantees.
#[tokio::test]
async fn unsatisfiable_nack_exhausts_budget_then_degrades() {
    let (ch, mut rx0) = channel_with_outbox_floor_6().await;

    for _ in 0..4 {
        ch.handle_server_nack(&[1, 2, 3, 4, 5], None).await.unwrap();
    }

    assert_eq!(ch.metrics.nack_unsatisfiable_total.load(Ordering::Relaxed), 4);
    assert_eq!(ch.metrics.link_degraded_total.load(Ordering::Relaxed), 1);
    assert!(ch.is_link_degraded());
    // The first three events request reconnect; the fourth enters degraded mode.
    assert_eq!(ch.metrics.resync_requested_total.load(Ordering::Relaxed), 3);
    assert!(rx0.try_recv().is_err());

    assert!(
        ch.send(Bytes::from_static(b"z")).await.is_err(),
        "degraded mode should reject send"
    );
    assert!(
        ch.send_bounded(Bytes::from_static(b"z"), Duration::from_millis(50))
            .await
            .is_err(),
        "degraded mode should reject send_bounded"
    );
}

// 23. Missing range overlaps outbox, but its first requested sequence is gone: still desynchronized.
//
// The peer expects last_seen+1. Without missing_lo, sending later entries
// produces another Gap. Checking only the high end delays the inevitable
// desynchronization by one RTT and causes an unnecessary replay.
#[tokio::test]
async fn partially_satisfiable_nack_is_desync_and_never_resends() {
    let (ch, mut rx0) = channel_with_outbox_floor_6().await;

    ch.handle_server_nack(&[3, 4, 5, 6], None).await.unwrap();

    assert_eq!(ch.metrics.nack_unsatisfiable_total.load(Ordering::Relaxed), 1);
    assert!(rx0.try_recv().is_err(), "desynchronized channel must not resend frames");
}

// 23b. If the first requested sequence is below the outbox floor, resend nothing.
#[tokio::test]
async fn nack_below_outbox_floor_never_resends() {
    let ch = make_channel_desync(AckModel::Resend { retention_ms: 30_000 }, false, false, 500);
    let mut rx0 = install_slot(&ch, 0).await;
    for _ in 0..4 {
        ch.send(Bytes::from_static(b"a")).await.unwrap();
    }
    for _ in 0..4 {
        let _ = rx0.recv().await.unwrap();
    }
    // Outbox retains sequences 3 and 4.
    ch.handle_server_ack(2).await;

    ch.handle_server_nack(&[1, 2, 3], None).await.unwrap();

    assert_eq!(ch.metrics.nack_unsatisfiable_total.load(Ordering::Relaxed), 1);
    assert!(rx0.try_recv().is_err());
}

// 24. Filling the gap clears degraded mode and restores reset budget.
#[tokio::test]
async fn satisfiable_nack_clears_degraded_state() {
    let (ch, _rx0) = channel_with_outbox_floor_6().await;

    for _ in 0..4 {
        ch.handle_server_nack(&[1, 2, 3, 4, 5], None).await.unwrap();
    }
    assert!(ch.is_link_degraded());

    // Every missing sequence is in the outbox and can be replayed.
    ch.handle_server_nack(&[7, 8], None).await.unwrap();
    assert!(!ch.is_link_degraded(), "a satisfiable NACK should clear degraded mode");
    assert!(ch.send(Bytes::from_static(b"z")).await.is_ok());
}

// 25. An empty outbox is not desynchronized; no frame remains to trigger a Gap.
#[tokio::test]
async fn empty_outbox_nack_is_not_treated_as_desync() {
    let ch = make_channel(AckModel::Resend { retention_ms: 50 }, 2, 1024 * 1024);
    let _rx0 = install_slot(&ch, 0).await;
    for _ in 0..5 {
        ch.send(Bytes::from_static(b"a")).await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(120)).await;
    ch.run_outbox_evict_tick().await;

    ch.handle_server_nack(&[3], None).await.unwrap();

    assert_eq!(ch.metrics.nack_unsatisfiable_total.load(Ordering::Relaxed), 0);
    assert!(!ch.is_link_degraded());
    assert_eq!(ch.metrics.nack_evicted_total.load(Ordering::Relaxed), 1);
}

// 26. send_bounded bounds its wait for write_order_lock and returns Err on timeout.
#[tokio::test]
async fn send_bounded_lock_wait_has_deadline() {
    let ch = make_channel(AckModel::Resend { retention_ms: 30_000 }, 2, 1024 * 1024);
    let _rx0 = install_slot(&ch, 0).await;

    let held = ch.write_order_lock.lock().await;
    let began = Instant::now();
    let r = ch
        .send_bounded(Bytes::from_static(b"x"), Duration::from_millis(80))
        .await;
    let waited = began.elapsed();

    assert!(r.is_err(), "lock wait timeout should return Err");
    assert_eq!(ch.metrics.send_lock_timeout_total.load(Ordering::Relaxed), 1);
    assert!(
        waited < Duration::from_secs(5),
        "must not wait indefinitely, actual {:?}",
        waited
    );
    drop(held);
}

// 27. One NACK round emits one aggregate event while counting evicted entries individually.
#[tokio::test]
async fn nack_evicted_metric_counts_every_seq() {
    let (ch, _rx0) = channel_with_outbox_floor_6().await;

    // Sequence 8 matches, replay 8..=10; 11 and 12 exceed the outbox ceiling and count as two evictions.
    ch.handle_server_nack(&[8, 11, 12], None).await.unwrap();
    assert_eq!(ch.metrics.nack_evicted_total.load(Ordering::Relaxed), 2);

    // Repeat the same missing range in another round.
    ch.handle_server_nack(&[8, 11, 12], None).await.unwrap();
    assert_eq!(ch.metrics.nack_evicted_total.load(Ordering::Relaxed), 4);
}

// ---------- Sequence rebasing with at-most-once handling ----------

/// Test spy for `on_dropped`.
struct DropSpy {
    dropped: Arc<TokioMutex<Vec<(u64, Bytes, String)>>>,
}

#[async_trait]
impl RejectNotifier for DropSpy {
    async fn on_reject(&self, _seq: u64, _payload: Option<Bytes>, _reason: String) {}
    async fn on_dropped(&self, seq: u64, payload: Bytes, reason: &str) {
        self.dropped.lock().await.push((seq, payload, reason.to_string()));
    }
}

fn make_rebase_channel(
    resend_sent_frames: bool,
    notifier: Option<Arc<dyn RejectNotifier>>,
) -> Arc<RedundantChannel<MockTransport>> {
    let cfg = RedundantConfig {
        channel_label: "test".to_string(),
        slot_count: 2,
        ack_model: AckModel::Resend { retention_ms: 30_000 },
        outbox_high_water_bytes: 1024 * 1024,
        keep_sending_on_seq_desync: true,
        seq_rebase_resend_sent_frames: resend_sent_frames,
        seq_rebase_min_interval_ms: 0,
        ..Default::default()
    };
    let transport = Arc::new(MockTransport {
        label: "mock".to_string(),
    });
    RedundantChannel::new(ChannelId::new_v4(), transport, cfg, None, notifier)
}

/// Build a rebase channel retaining only sequences 3 and 4, marking wire status by flags.
///
/// The peer expects 1 while our floor is 3, as after a peer restart resets sequencing.
async fn channel_with_seq_3_and_4(
    sent_3: bool,
    sent_4: bool,
    resend_sent_frames: bool,
    notifier: Option<Arc<dyn RejectNotifier>>,
) -> (Arc<RedundantChannel<MockTransport>>, mpsc::Receiver<OutboundFrame>) {
    let ch = make_rebase_channel(resend_sent_frames, notifier);
    let mut rx0 = install_slot(&ch, 0).await;
    for p in [
        Bytes::from_static(b"p1"),
        Bytes::from_static(b"p2"),
        Bytes::from_static(b"p3"),
        Bytes::from_static(b"p4"),
    ] {
        ch.send(p).await.unwrap();
    }
    for _ in 0..4 {
        let _ = rx0.recv().await.unwrap();
    }
    ch.handle_server_ack(2).await;
    if sent_3 {
        assert!(ch.mark_wire_sent_for_test(3).await);
    }
    if sent_4 {
        assert!(ch.mark_wire_sent_for_test(4).await);
    }
    (ch, rx0)
}

// 28. Drop every frame already written to the wire; resend none.
#[tokio::test]
async fn rebase_drops_wire_sent_frames_and_never_resends_them() {
    let (ch, mut rx0) = channel_with_seq_3_and_4(true, true, false, None).await;

    ch.handle_server_nack(&[1, 2], None).await.unwrap();

    assert!(rx0.try_recv().is_err(), "frames already written must not be resent");
    assert_eq!(ch.outbox_depth().await, 0);
    assert_eq!(
        ch.next_seq(),
        1,
        "the next new order should get the peer's expected sequence"
    );
    assert_eq!(ch.metrics.seq_rebase_total.load(Ordering::Relaxed), 1);
    assert_eq!(
        ch.metrics.seq_rebase_dropped_sent_frames_total.load(Ordering::Relaxed),
        2
    );
    assert!(!ch.is_link_degraded());
}

// 29. Renumber and send only frames never written to the wire.
#[tokio::test]
async fn rebase_renumbers_only_unsent_frames() {
    let (ch, mut rx0) = channel_with_seq_3_and_4(true, false, false, None).await;

    ch.handle_server_nack(&[1, 2], None).await.unwrap();

    let f = rx0.try_recv().expect("unsent frame should be sent with a new sequence");
    assert_eq!(f.seq, 1);
    assert_eq!(f.payload, Bytes::from_static(b"p4"));
    assert!(rx0.try_recv().is_err());
    assert_eq!(ch.outbox_depth().await, 1);
    assert_eq!(ch.next_seq(), 2);
    assert_eq!(ch.metrics.seq_rebase_unsent_frames_total.load(Ordering::Relaxed), 1);
}

// 30. Return every dropped frame with its full payload to the business layer.
#[tokio::test]
async fn rebase_notifies_dropped_frames_with_payload() {
    let dropped = Arc::new(TokioMutex::new(Vec::new()));
    let spy: Arc<dyn RejectNotifier> = Arc::new(DropSpy {
        dropped: dropped.clone(),
    });
    let (ch, _rx0) = channel_with_seq_3_and_4(true, true, false, Some(spy)).await;

    ch.handle_server_nack(&[1, 2], None).await.unwrap();

    let g = dropped.lock().await;
    assert_eq!(g.len(), 2);
    assert_eq!(g[0].0, 3);
    assert_eq!(g[0].1, Bytes::from_static(b"p3"));
    assert_eq!(g[0].2, DROP_REASON_SEQ_DESYNC_REBASE);
    assert_eq!(g[1].0, 4);
    assert_eq!(g[1].1, Bytes::from_static(b"p4"));
}

// 31. Renumbering must preserve order-to-order sequence.
#[tokio::test]
async fn rebase_preserves_relative_order_of_unsent() {
    let (ch, mut rx0) = channel_with_seq_3_and_4(false, false, false, None).await;

    ch.handle_server_nack(&[1, 2], None).await.unwrap();

    let a = rx0.try_recv().unwrap();
    let b = rx0.try_recv().unwrap();
    assert_eq!((a.seq, a.payload.clone()), (1, Bytes::from_static(b"p3")));
    assert_eq!((b.seq, b.payload.clone()), (2, Bytes::from_static(b"p4")));
    assert_eq!(ch.next_seq(), 3);
}

// 32. Rebasing changes only the Envelope sequence, never payload bytes.
#[tokio::test]
async fn rebase_does_not_touch_payload_bytes() {
    let (ch, mut rx0) = channel_with_seq_3_and_4(false, false, false, None).await;

    ch.handle_server_nack(&[1, 2], None).await.unwrap();

    assert_eq!(rx0.try_recv().unwrap().payload, Bytes::from_static(b"p3"));
    assert_eq!(rx0.try_recv().unwrap().payload, Bytes::from_static(b"p4"));
}

// 33. Drop stale pre-rebase frames without writing or marking them sent.
#[tokio::test]
async fn writer_drops_frames_with_stale_epoch() {
    let (ch, _rx0) = channel_with_seq_3_and_4(false, false, false, None).await;
    let stale = ch.seq_epoch_for_test();
    ch.bump_seq_epoch_for_test();

    let link = ch.current_link_for_test(0);
    assert!(
        !ch.mark_frame_wire_sent(3, stale, link).await,
        "stale-epoch frame must not be written"
    );
    assert!(ch.mark_frame_wire_sent(3, ch.seq_epoch_for_test(), link).await);
}

// 34. Core invariant: each payload appears at most once on the wire.
//
// Simulate writer dequeue, epoch check, marking, and write, including mpsc
// entries left over across rebasing.
#[tokio::test]
async fn rebase_never_produces_duplicate_payload_on_wire() {
    let ch = make_rebase_channel(false, None);
    let (mut rx0, link) = install_slot_linked(&ch, 0).await;
    let payloads: Vec<Bytes> = (1..=6u8).map(|i| Bytes::from(vec![i])).collect();
    for p in &payloads {
        ch.send(p.clone()).await.unwrap();
    }

    // Writer sends the first four; entries 5 and 6 remain queued in mpsc.
    let mut on_wire: Vec<Bytes> = Vec::new();
    for _ in 0..4 {
        let f = rx0.recv().await.unwrap();
        if ch.mark_frame_wire_sent(f.seq, f.epoch, link).await {
            on_wire.push(f.payload);
        }
    }
    // Outbox retains 3..=6; 3 and 4 were sent, 5 and 6 were not.
    ch.handle_server_ack(2).await;

    ch.handle_server_nack(&[1, 2], None).await.unwrap();

    // Drain mpsc: epoch checks block stale entries; only two renumbered ones can be sent.
    while let Ok(f) = rx0.try_recv() {
        if ch.mark_frame_wire_sent(f.seq, f.epoch, link).await {
            on_wire.push(f.payload);
        }
    }

    let mut sorted = on_wire.clone();
    sorted.sort();
    let before = sorted.len();
    sorted.dedup();
    assert_eq!(
        before,
        sorted.len(),
        "a payload appeared more than once on the wire: {on_wire:?}"
    );
    assert_eq!(on_wire.len(), 6, "all six orders should each reach the wire once");
}

// 35. Throttling limits rebasing frequency: a second desync within the interval does not rebase.
//
// The first rebase aligns the outbox to peer expectations, making the same
// gap satisfiable. To test throttling, request a sequence below the new floor.
#[tokio::test]
async fn rebase_respects_min_interval() {
    let (ch, mut rx0) = channel_with_outbox_floor_6_cfg(true, 500).await;

    // Outbox 6..=10, peer expects 5: rebase to 5..=9.
    ch.handle_server_nack(&[5], None).await.unwrap();
    assert_eq!(ch.metrics.seq_rebase_total.load(Ordering::Relaxed), 1);
    while rx0.try_recv().is_ok() {}

    // Peer then expects 1: still desynchronized but within the minimum interval.
    ch.handle_server_nack(&[1, 2], None).await.unwrap();

    assert_eq!(
        ch.metrics.seq_rebase_total.load(Ordering::Relaxed),
        1,
        "second desync within the minimum interval must not trigger another rebase"
    );
    assert_eq!(ch.metrics.nack_unsatisfiable_total.load(Ordering::Relaxed), 2);
    assert!(rx0.try_recv().is_err(), "throttled round must not send frames");
}

// 36. The rebase path never enters degraded mode and continues accepting sends.
#[tokio::test]
async fn rebase_does_not_degrade_when_flag_true() {
    let (ch, _rx0) = channel_with_outbox_floor_6_cfg(true, 0).await;

    for _ in 0..10 {
        ch.handle_server_nack(&[1, 2, 3, 4, 5], None).await.unwrap();
    }

    assert!(!ch.is_link_degraded());
    assert_eq!(ch.metrics.link_degraded_total.load(Ordering::Relaxed), 0);
    assert_eq!(ch.metrics.resync_requested_total.load(Ordering::Relaxed), 0);
    assert!(ch.send(Bytes::from_static(b"z")).await.is_ok());
}

// 37. Disabling rebasing restores the reset-budget/degraded path and its exact error message.
#[tokio::test]
async fn flag_false_keeps_legacy_degrade_path() {
    let (ch, mut rx0) = channel_with_outbox_floor_6_cfg(false, 0).await;

    for _ in 0..4 {
        ch.handle_server_nack(&[1, 2, 3, 4, 5], None).await.unwrap();
    }

    assert_eq!(ch.metrics.link_degraded_total.load(Ordering::Relaxed), 1);
    assert_eq!(ch.metrics.resync_requested_total.load(Ordering::Relaxed), 3);
    assert_eq!(ch.metrics.seq_rebase_total.load(Ordering::Relaxed), 0);
    assert!(ch.is_link_degraded());
    assert!(rx0.try_recv().is_err());

    let err = ch.send(Bytes::from_static(b"z")).await.unwrap_err().to_string();
    assert!(
        err.contains(
            "is sequence-desynchronized from the peer and the reset budget is exhausted; sending is suspended"
        ),
        "operational alerts depend on the degraded-mode error text: {err}"
    );
}

// 38. Send no frames in degraded mode.
//
// Blocking new sends but replaying NACKs would keep the channel transmitting
// while the business layer rejects orders. This partially unsatisfiable NACK
// does not clear degraded mode and could otherwise cause endless replay.
#[tokio::test]
async fn degraded_channel_ignores_nack_resend() {
    let (ch, mut rx0) = channel_with_outbox_floor_6_cfg(false, 0).await;
    for _ in 0..4 {
        ch.handle_server_nack(&[1, 2, 3, 4, 5], None).await.unwrap();
    }
    assert!(ch.is_link_degraded());

    ch.handle_server_nack(&[8, 11, 12], None).await.unwrap();

    assert!(rx0.try_recv().is_err());
    assert!(
        ch.is_link_degraded(),
        "partially unsatisfiable NACK must not clear degraded mode"
    );
    assert!(ch.metrics.nack_ignored_degraded_total.load(Ordering::Relaxed) >= 1);
}

// 38b. A fully satisfiable NACK clears degraded mode and fills the gap.
#[tokio::test]
async fn degraded_channel_recovers_on_fully_satisfiable_nack() {
    let (ch, mut rx0) = channel_with_outbox_floor_6_cfg(false, 0).await;
    for _ in 0..4 {
        ch.handle_server_nack(&[1, 2, 3, 4, 5], None).await.unwrap();
    }
    assert!(ch.is_link_degraded());

    ch.handle_server_nack(&[7, 8], None).await.unwrap();

    assert!(!ch.is_link_degraded(), "satisfiable NACK should clear degraded mode");
    let mut seqs = Vec::new();
    while let Ok(f) = rx0.try_recv() {
        seqs.push(f.seq);
    }
    assert_eq!(seqs, vec![7, 8, 9, 10]);
}

// 39. Failed delivery must leave no pending outbox entry.
//
// After the caller receives Err and rejects the order, retaining the entry
// would replay it on reconnect despite the client being told it was rejected.
#[tokio::test]
async fn dispatch_failure_leaves_no_outbox_residue() {
    let ch = make_channel(AckModel::Resend { retention_ms: 30_000 }, 2, 1024 * 1024);

    assert!(ch.send(Bytes::from_static(b"x")).await.is_err());

    assert_eq!(ch.outbox_depth().await, 0);
    assert_eq!(ch.next_seq(), 1, "failed delivery must not advance the sequence");
    assert_eq!(ch.metrics.dispatch_rollback_total.load(Ordering::Relaxed), 1);
}

// 40. Strictly idempotent downstream can opt to renumber and resend even sent frames.
#[tokio::test]
async fn resend_sent_frames_true_restores_full_replay() {
    let (ch, mut rx0) = channel_with_seq_3_and_4(true, true, true, None).await;

    ch.handle_server_nack(&[1, 2], None).await.unwrap();

    let a = rx0.try_recv().unwrap();
    let b = rx0.try_recv().unwrap();
    assert_eq!((a.seq, a.payload.clone()), (1, Bytes::from_static(b"p3")));
    assert_eq!((b.seq, b.payload.clone()), (2, Bytes::from_static(b"p4")));
    assert_eq!(ch.outbox_depth().await, 2);
    assert_eq!(
        ch.metrics.seq_rebase_dropped_sent_frames_total.load(Ordering::Relaxed),
        0
    );
}

// 41. Rebasing moves the in-flight request map; dropped requests fail immediately.
#[tokio::test]
async fn rebase_remaps_pending_requests() {
    let (ch, _rx0) = channel_with_seq_3_and_4(true, false, false, None).await;
    let (tx_sent, rx_sent) = tokio::sync::oneshot::channel::<Result<Bytes>>();
    let (tx_unsent, rx_unsent) = tokio::sync::oneshot::channel::<Result<Bytes>>();
    {
        let mut g = ch.pending_requests.lock().unwrap();
        g.insert(3, tx_sent);
        g.insert(4, tx_unsent);
    }

    ch.handle_server_nack(&[1, 2], None).await.unwrap();

    // A dropped request fails immediately without waiting for timeout.
    assert!(rx_sent.await.expect("oneshot should resolve rather than drop").is_err());
    // The unsent request moves to sequence 1 and must match the peer's reply.
    ch.deliver_process_reply(1, crate::uds_mux_protocol::STATUS_OK, b"pong".to_vec());
    assert_eq!(rx_unsent.await.unwrap().unwrap(), Bytes::from_static(b"pong"));
}

// 42. An expired unsent entry needs a rejection path because the client received no reply.
#[tokio::test]
async fn outbox_retention_expiry_notifies_never_sent_frames() {
    let dropped = Arc::new(TokioMutex::new(Vec::new()));
    let spy: Arc<dyn RejectNotifier> = Arc::new(DropSpy {
        dropped: dropped.clone(),
    });
    let cfg = RedundantConfig {
        channel_label: "test".to_string(),
        slot_count: 2,
        ack_model: AckModel::Resend { retention_ms: 50 },
        outbox_high_water_bytes: 1024 * 1024,
        ..Default::default()
    };
    let transport = Arc::new(MockTransport {
        label: "mock".to_string(),
    });
    let ch = RedundantChannel::new(ChannelId::new_v4(), transport, cfg, None, Some(spy));
    let mut rx0 = install_slot(&ch, 0).await;
    ch.send(Bytes::from_static(b"never")).await.unwrap();
    ch.send(Bytes::from_static(b"onwire")).await.unwrap();
    for _ in 0..2 {
        let _ = rx0.recv().await.unwrap();
    }
    // Only the second entry passed through the writer.
    assert!(ch.mark_wire_sent_for_test(2).await);

    tokio::time::sleep(Duration::from_millis(120)).await;
    ch.run_outbox_evict_tick().await;

    let g = dropped.lock().await;
    assert_eq!(
        g.len(),
        1,
        "treat a previously sent entry as delivered without notifying the client"
    );
    assert_eq!(g[0].1, Bytes::from_static(b"never"));
    assert_eq!(g[0].2, DROP_REASON_OUTBOX_RETENTION_EXPIRED);
}

// ---------- Receiver baseline on first observation ----------

// 43. A new sequencer uses its first received sequence as the baseline, whatever its value.
#[test]
fn sequencer_first_seen_sets_baseline() {
    let seq = ChannelSequencer::new(ChannelId::new_v4());
    assert_eq!(seq.last_seen(), None);
    assert_eq!(seq.classify(480_000), SequencerDecision::Process);
    assert_eq!(seq.last_seen(), Some(480_000));
}

// 44. After baselining, consecutive sequences are still required and gaps detected.
#[test]
fn sequencer_first_seen_then_gap_still_detected() {
    let seq = ChannelSequencer::new(ChannelId::new_v4());
    assert_eq!(seq.classify(480_000), SequencerDecision::Process);
    assert_eq!(seq.classify(480_002), SequencerDecision::Gap { expected: 480_001 });
    assert_eq!(seq.classify(480_001), SequencerDecision::Process);
}

// 45. Reset returns to unseen state, not sequence zero; the next frame establishes a new baseline.
#[test]
fn sequencer_reset_restores_unseen_baseline() {
    let seq = ChannelSequencer::new(ChannelId::new_v4());
    seq.classify(10);
    seq.reset();
    assert_eq!(seq.last_seen(), None);
    assert_eq!(
        seq.last_seen_or_zero(),
        0,
        "sentinel must not leak as an enormous ACK value"
    );
    assert_eq!(seq.classify(999), SequencerDecision::Process);
}

// 46. Before any frame is seen, commit establishes the first baseline.
#[test]
fn sequencer_commit_on_unseen_sets_baseline() {
    let seq = ChannelSequencer::new(ChannelId::new_v4());
    seq.commit(77);
    assert_eq!(seq.last_seen(), Some(77));
    assert_eq!(seq.classify(78), SequencerDecision::Process);
}

// ---------- Renumbering frames proven unprocessed on the same link ----------

// 47. A frame sent on the NACK-producing link can be renumbered and resent on that same link.
//
// After a peer restart, its sequencer may NACK for sequence 1 while our first
// frame has a much higher sequence. The NACK proves nothing on this connection
// was processed, so the order can be safely resent on the same TCP stream.
#[tokio::test]
async fn rebase_resends_frames_proven_unsent_on_the_same_link() {
    let dropped = Arc::new(TokioMutex::new(Vec::new()));
    let spy: Arc<dyn RejectNotifier> = Arc::new(DropSpy {
        dropped: dropped.clone(),
    });
    let (ch, mut rx0) = channel_with_seq_3_and_4(true, true, false, Some(spy)).await;
    let link = ch.current_link_for_test(0);

    ch.handle_server_nack(&[1, 2], Some(link)).await.unwrap();

    let a = rx0
        .try_recv()
        .expect("provably unprocessed same-link frame should be renumbered and resent");
    let b = rx0
        .try_recv()
        .expect("provably unprocessed same-link frame should be renumbered and resent");
    assert_eq!((a.seq, a.payload.clone()), (1, Bytes::from_static(b"p3")));
    assert_eq!((b.seq, b.payload.clone()), (2, Bytes::from_static(b"p4")));
    assert!(rx0.try_recv().is_err());
    assert_eq!(ch.outbox_depth().await, 2);
    assert_eq!(
        ch.next_seq(),
        3,
        "sequence baseline should include same-link retransmissions"
    );
    assert_eq!(
        ch.metrics
            .seq_rebase_resent_same_link_frames_total
            .load(Ordering::Relaxed),
        2
    );
    assert_eq!(
        ch.metrics.seq_rebase_dropped_sent_frames_total.load(Ordering::Relaxed),
        0
    );
    assert_eq!(
        ch.metrics.seq_rebase_unsent_frames_total.load(Ordering::Relaxed),
        0,
        "never-sent and same-link retransmission are distinct counters"
    );
    assert!(
        dropped.lock().await.is_empty(),
        "no rejection should be reported when no order was dropped"
    );
}

// 48. Drop frames written on an earlier link even if a new link sends a NACK.
//
// A peer restart closes TCP. Across reconnection, an old frame may have been
// processed and sent to the exchange, so resending risks a duplicate order.
#[tokio::test]
async fn rebase_still_drops_frames_sent_on_a_previous_link() {
    let dropped = Arc::new(TokioMutex::new(Vec::new()));
    let spy: Arc<dyn RejectNotifier> = Arc::new(DropSpy {
        dropped: dropped.clone(),
    });
    let (ch, _rx_a) = channel_with_seq_3_and_4(true, true, false, Some(spy)).await;
    let link_a = ch.current_link_for_test(0);

    // Reconnecting the same slot creates a new generation and TCP stream.
    ch.kill_slot_for_test(0, "peer closed").await;
    let (mut rx_b, link_b) = install_slot_linked(&ch, 0).await;
    assert_ne!(link_a, link_b, "reconnection must have a new link identity");

    ch.handle_server_nack(&[1, 2], Some(link_b)).await.unwrap();

    assert!(rx_b.try_recv().is_err(), "cross-link frames must never be resent");
    assert_eq!(ch.outbox_depth().await, 0);
    assert_eq!(
        ch.metrics.seq_rebase_dropped_sent_frames_total.load(Ordering::Relaxed),
        2
    );
    assert_eq!(
        ch.metrics
            .seq_rebase_resent_same_link_frames_total
            .load(Ordering::Relaxed),
        0
    );
    assert_eq!(
        dropped.lock().await.len(),
        2,
        "each dropped order needs a rejection report"
    );
}

// 49. Drop a frame if its resend would use another link, even when its NACK came from the original.
//
// Separate TCP streams have no shared ordering. The peer might process both
// copies as first-seen frames on different links, duplicating the order.
#[tokio::test]
async fn rebase_drops_same_link_frames_when_resend_goes_to_another_slot() {
    let (ch, _rx0) = channel_with_seq_3_and_4(true, true, false, None).await;
    let link0 = ch.current_link_for_test(0);
    let (mut rx1, link1) = install_slot_linked(&ch, 1).await;
    assert_ne!(link0, link1);

    ch.kill_slot_for_test(0, "active down").await;
    ch.failover_active().await.unwrap();
    assert_eq!(ch.active_idx_for_test(), 1);
    // Drain failover replay before testing this case.
    while rx1.try_recv().is_ok() {}

    ch.handle_server_nack(&[1, 2], Some(link0)).await.unwrap();

    assert!(rx1.try_recv().is_err(), "resend on another link must be blocked");
    assert_eq!(ch.outbox_depth().await, 0);
    assert_eq!(
        ch.metrics.seq_rebase_dropped_sent_frames_total.load(Ordering::Relaxed),
        2
    );
    assert_eq!(
        ch.metrics
            .seq_rebase_resent_same_link_frames_total
            .load(Ordering::Relaxed),
        0
    );
}

// 50. Mixed same-link resends and never-sent entries retain consecutive sequences and relative order.
//
// Order sequence carries business meaning, such as cancel before replace or
// buy before sell; rebasing must not reorder the stream.
#[tokio::test]
async fn rebase_keeps_order_when_same_link_and_unsent_frames_mix() {
    let ch = make_rebase_channel(false, None);
    let (mut rx0, link) = install_slot_linked(&ch, 0).await;
    for i in 1..=7u8 {
        ch.send(Bytes::from(vec![i])).await.unwrap();
    }
    for _ in 0..7 {
        let _ = rx0.recv().await.unwrap();
    }
    ch.handle_server_ack(2).await;
    // Outbox retains 3..=7; the first three passed the writer, last two remain queued.
    for seq in 3..=5u64 {
        assert!(ch.mark_wire_sent_on_link_for_test(seq, link).await);
    }

    ch.handle_server_nack(&[1, 2], Some(link)).await.unwrap();

    let mut got: Vec<(u64, u8)> = Vec::new();
    while let Ok(f) = rx0.try_recv() {
        got.push((f.seq, f.payload[0]));
    }
    assert_eq!(
        got,
        vec![(1, 3), (2, 4), (3, 5), (4, 6), (5, 7)],
        "renumbering must be consecutive and preserve original order"
    );
    assert_eq!(ch.next_seq(), 6);
    assert_eq!(
        ch.metrics
            .seq_rebase_resent_same_link_frames_total
            .load(Ordering::Relaxed),
        3
    );
    assert_eq!(ch.metrics.seq_rebase_unsent_frames_total.load(Ordering::Relaxed), 2);
    assert_eq!(
        ch.metrics.seq_rebase_dropped_sent_frames_total.load(Ordering::Relaxed),
        0
    );
}

// 51. After renumbering, each entry must forget its previous link identity.
//
// The new sequence has not been written on any link. Keeping the old identity
// would contaminate the next rebase decision.
#[tokio::test]
async fn renumbered_entries_forget_which_link_they_were_written_on() {
    let (ch, _rx0) = channel_with_seq_3_and_4(true, true, false, None).await;
    let link = ch.current_link_for_test(0);

    ch.handle_server_nack(&[1, 2], Some(link)).await.unwrap();

    let pending = ch.outbox.iter_pending().await;
    assert_eq!(pending.len(), 2);
    assert!(
        pending.iter().all(|e| !e.wire_sent && e.sent_on.is_none()),
        "renumbered entry must be unsent and unbound to any link"
    );
}

// 52. Consecutive rebases must use each round's link identity independently.
//
// If renumbering retained the old link identity, the next rebase would
// misclassify frames sent on the new link as cross-link and silently drop them.
#[tokio::test]
async fn second_rebase_judges_by_the_link_that_actually_wrote_the_frame() {
    let (ch, mut rx_a) = channel_with_outbox_floor_6_cfg(true, 0).await;
    let link_a = ch.current_link_for_test(0);
    for seq in 6..=10u64 {
        assert!(ch.mark_wire_sent_on_link_for_test(seq, link_a).await);
    }

    ch.handle_server_nack(&[5], Some(link_a)).await.unwrap();

    assert_eq!(
        ch.metrics
            .seq_rebase_resent_same_link_frames_total
            .load(Ordering::Relaxed),
        5
    );
    while rx_a.try_recv().is_ok() {}

    // Switch links and write the full renumbered queue (now 5..=9) on the new link.
    ch.kill_slot_for_test(0, "peer closed").await;
    let (mut rx_b, link_b) = install_slot_linked(&ch, 0).await;
    for seq in 5..=9u64 {
        assert!(ch.mark_wire_sent_on_link_for_test(seq, link_b).await);
    }

    ch.handle_server_nack(&[1], Some(link_b)).await.unwrap();

    let mut seqs: Vec<u64> = Vec::new();
    while let Ok(f) = rx_b.try_recv() {
        seqs.push(f.seq);
    }
    assert_eq!(
        seqs,
        vec![1, 2, 3, 4, 5],
        "all five should resend on the second round's same link"
    );
    assert_eq!(
        ch.metrics.seq_rebase_dropped_sent_frames_total.load(Ordering::Relaxed),
        0
    );
    assert_eq!(
        ch.metrics
            .seq_rebase_resent_same_link_frames_total
            .load(Ordering::Relaxed),
        10
    );
}

// 53. Even with same-link resends, stale old-sequence frames must not be written.
//
// The same payload may appear once under an old out-of-sequence number and
// once under the valid new number on the same link. A queued stale copy must
// not add a third appearance.
#[tokio::test]
async fn same_link_rebase_still_blocks_stale_epoch_residue() {
    let ch = make_rebase_channel(false, None);
    let (mut rx0, link) = install_slot_linked(&ch, 0).await;
    for i in 1..=6u8 {
        ch.send(Bytes::from(vec![i])).await.unwrap();
    }

    // Writer sends the first four; entries 5 and 6 remain queued in mpsc.
    let mut on_wire: Vec<(u64, u8)> = Vec::new();
    for _ in 0..4 {
        let f = rx0.recv().await.unwrap();
        if ch.mark_frame_wire_sent(f.seq, f.epoch, link).await {
            on_wire.push((f.seq, f.payload[0]));
        }
    }
    ch.handle_server_ack(2).await;

    ch.handle_server_nack(&[1, 2], Some(link)).await.unwrap();

    while let Ok(f) = rx0.try_recv() {
        if ch.mark_frame_wire_sent(f.seq, f.epoch, link).await {
            on_wire.push((f.seq, f.payload[0]));
        }
    }

    assert_eq!(
        on_wire,
        vec![(1, 1), (2, 2), (3, 3), (4, 4), (1, 3), (2, 4), (3, 5), (4, 6)],
        "epoch check must block stale 5 and 6; only four renumbered frames may be written"
    );
    assert!(
        !on_wire.contains(&(5, 5)) && !on_wire.contains(&(6, 6)),
        "queued stale 5 and 6 must not be written under their old sequences"
    );
    // The two appearances have different sequences; the peer drops the old
    // gap frame before processing the new valid one.
    for payload in [3u8, 4u8] {
        let seqs: Vec<u64> = on_wire.iter().filter(|(_, p)| *p == payload).map(|(s, _)| *s).collect();
        assert_eq!(seqs.len(), 2);
        assert_ne!(
            seqs[0], seqs[1],
            "two appearances of one payload must have different sequences"
        );
    }
}

// 54. Disabling the setting restores behavior without same-link proof.
//
// This rollback drops all frames previously written, including same-link ones.
#[tokio::test]
async fn same_link_resend_disabled_falls_back_to_dropping_everything() {
    let cfg = RedundantConfig {
        channel_label: "test".to_string(),
        slot_count: 2,
        ack_model: AckModel::Resend { retention_ms: 30_000 },
        outbox_high_water_bytes: 1024 * 1024,
        keep_sending_on_seq_desync: true,
        seq_rebase_resend_sent_frames: false,
        seq_rebase_resend_same_link_frames: false,
        seq_rebase_min_interval_ms: 0,
        ..Default::default()
    };
    let transport = Arc::new(MockTransport {
        label: "mock".to_string(),
    });
    let ch = RedundantChannel::new(ChannelId::new_v4(), transport, cfg, None, None);
    let (mut rx0, link) = install_slot_linked(&ch, 0).await;
    for p in [
        Bytes::from_static(b"p1"),
        Bytes::from_static(b"p2"),
        Bytes::from_static(b"p3"),
        Bytes::from_static(b"p4"),
    ] {
        ch.send(p).await.unwrap();
    }
    for _ in 0..4 {
        let _ = rx0.recv().await.unwrap();
    }
    ch.handle_server_ack(2).await;
    assert!(ch.mark_wire_sent_on_link_for_test(3, link).await);
    assert!(ch.mark_wire_sent_on_link_for_test(4, link).await);

    ch.handle_server_nack(&[1, 2], Some(link)).await.unwrap();

    assert!(
        rx0.try_recv().is_err(),
        "disabled setting should drop even same-link frames"
    );
    assert_eq!(ch.outbox_depth().await, 0);
    assert_eq!(ch.next_seq(), 1);
    assert_eq!(
        ch.metrics.seq_rebase_dropped_sent_frames_total.load(Ordering::Relaxed),
        2
    );
    assert_eq!(
        ch.metrics
            .seq_rebase_resent_same_link_frames_total
            .load(Ordering::Relaxed),
        0
    );
}

// ---------- Peer rejection attribution and cleanup ----------

/// Rejected entry: `(seq, payload recovered by the channel, reason)`.
type RejectedEntry = (u64, Option<Bytes>, String);

/// Test spy for `on_reject`, recording the recovered payload.
struct RejectSpy {
    rejected: Arc<TokioMutex<Vec<RejectedEntry>>>,
}

#[async_trait]
impl RejectNotifier for RejectSpy {
    async fn on_reject(&self, seq: u64, payload: Option<Bytes>, reason: String) {
        self.rejected.lock().await.push((seq, payload, reason));
    }
    async fn on_dropped(&self, _seq: u64, _payload: Bytes, _reason: &str) {}
}

/// Build a channel with p1 and p2 sent as sequences 1 and 2 on `link`, and return rejection records.
async fn channel_with_two_sent_frames() -> (
    Arc<RedundantChannel<MockTransport>>,
    mpsc::Receiver<OutboundFrame>,
    LinkTag,
    Arc<TokioMutex<Vec<(u64, Option<Bytes>, String)>>>,
) {
    let rejected = Arc::new(TokioMutex::new(Vec::new()));
    let spy: Arc<dyn RejectNotifier> = Arc::new(RejectSpy {
        rejected: rejected.clone(),
    });
    let ch = make_rebase_channel(false, Some(spy));
    let (mut rx0, link) = install_slot_linked(&ch, 0).await;
    ch.send(Bytes::from_static(b"p1")).await.unwrap();
    ch.send(Bytes::from_static(b"p2")).await.unwrap();
    for _ in 0..2 {
        let _ = rx0.recv().await.unwrap();
    }
    assert!(ch.mark_wire_sent_on_link_for_test(1, link).await);
    assert!(ch.mark_wire_sent_on_link_for_test(2, link).await);
    (ch, rx0, link, rejected)
}

// Rejection before ACK recovers and removes the pending payload so replay cannot resend it.
#[tokio::test]
async fn reject_before_ack_returns_payload_and_removes_it_from_outbox() {
    let (ch, _rx0, link, rejected) = channel_with_two_sent_frames().await;

    ch.handle_server_reject(1, "bad".to_string(), link).await;

    let g = rejected.lock().await;
    assert_eq!(g.len(), 1);
    assert_eq!(g[0].0, 1);
    assert_eq!(g[0].1, Some(Bytes::from_static(b"p1")));
    assert_eq!(g[0].2, "bad");
    assert_eq!(
        ch.outbox_depth().await,
        1,
        "rejected entry must leave the pending outbox"
    );
    assert_eq!(ch.metrics.reject_resolved_total.load(Ordering::Relaxed), 1);
    assert_eq!(ch.metrics.reject_unresolved_total.load(Ordering::Relaxed), 0);
}

// Rejection after cumulative ACK recovers the retained payload; a duplicate cannot match it again.
#[tokio::test]
async fn reject_after_ack_resolves_from_acked_tail_exactly_once() {
    let (ch, _rx0, link, rejected) = channel_with_two_sent_frames().await;
    ch.handle_server_ack(2).await;
    assert_eq!(ch.outbox_depth().await, 0);

    ch.handle_server_reject(2, "bad".to_string(), link).await;
    ch.handle_server_reject(2, "bad".to_string(), link).await;

    let g = rejected.lock().await;
    assert_eq!(g.len(), 2, "business layer should receive each rejection notification");
    assert_eq!(g[0].1, Some(Bytes::from_static(b"p2")));
    assert_eq!(g[1].1, None, "duplicate rejection must not recover an entry twice");
    assert_eq!(ch.metrics.reject_resolved_total.load(Ordering::Relaxed), 1);
    assert_eq!(ch.metrics.reject_unresolved_total.load(Ordering::Relaxed), 1);
}

// A rejection from another link has unknown attribution; do not recover or remove anything.
#[tokio::test]
async fn reject_from_a_link_that_never_wrote_the_frame_is_unresolved() {
    let (ch, _rx0, link, rejected) = channel_with_two_sent_frames().await;
    let other = LinkTag {
        slot_idx: link.slot_idx,
        gen: link.gen.wrapping_add(7),
    };

    ch.handle_server_reject(1, "bad".to_string(), other).await;

    assert_eq!(rejected.lock().await[0].1, None);
    assert_eq!(
        ch.outbox_depth().await,
        2,
        "unknown attribution must not change the outbox"
    );
    assert_eq!(ch.metrics.reject_unresolved_total.load(Ordering::Relaxed), 1);
}

// After failover replay, attribute a rejection to the most recently written link.
#[tokio::test]
async fn reject_on_the_replay_link_is_attributed_to_the_replayed_frame() {
    let (ch, _rx0, link, rejected) = channel_with_two_sent_frames().await;
    let (_rx1, link1) = install_slot_linked(&ch, 1).await;
    assert!(ch.mark_wire_sent_on_link_for_test(1, link1).await);

    ch.handle_server_reject(1, "bad".to_string(), link1).await;

    assert_eq!(rejected.lock().await[0].1, Some(Bytes::from_static(b"p1")));
    assert_ne!(link, link1);
}

// After rebasing, old-sequence rejections cannot affect renumbered orders;
// invalidate the ACK retention tail as well.
#[tokio::test]
async fn reject_after_rebase_never_hits_a_renumbered_frame() {
    let rejected = Arc::new(TokioMutex::new(Vec::new()));
    let spy: Arc<dyn RejectNotifier> = Arc::new(RejectSpy {
        rejected: rejected.clone(),
    });
    let ch = make_rebase_channel(false, Some(spy));
    let (mut rx0, link) = install_slot_linked(&ch, 0).await;
    for p in [
        Bytes::from_static(b"p1"),
        Bytes::from_static(b"p2"),
        Bytes::from_static(b"p3"),
        Bytes::from_static(b"p4"),
    ] {
        ch.send(p).await.unwrap();
    }
    for _ in 0..4 {
        let _ = rx0.recv().await.unwrap();
    }
    assert!(ch.mark_wire_sent_on_link_for_test(1, link).await);
    assert!(ch.mark_wire_sent_on_link_for_test(2, link).await);
    ch.handle_server_ack(2).await;

    // p3 and p4 were never sent; renumber them as 1 and 2 for delivery.
    ch.handle_server_nack(&[1, 2], None).await.unwrap();
    assert_eq!(ch.outbox_depth().await, 2);

    // A late rejection for old sequence 1 (p1) must not match new sequence 1 (p3).
    ch.handle_server_reject(1, "bad".to_string(), link).await;
    // A rejection for old sequence 2 (p2) cannot match its invalidated retention entry.
    ch.handle_server_reject(2, "bad".to_string(), link).await;

    let g = rejected.lock().await;
    assert_eq!(g[0].1, None);
    assert_eq!(g[1].1, None);
    assert_eq!(
        ch.outbox_depth().await,
        2,
        "old-sequence rejection must not remove renumbered orders"
    );
}
