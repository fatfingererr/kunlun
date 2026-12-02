//! End-to-end test of `RedundantChannel<TcpTransport>` (client) against `redundant_tcp_server`
//! (server): the client sends K4 uplink envelopes, the server decodes and commits them, and the
//! client's outbox drains once the cumulative ack arrives.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use kunlun_common::account_id::FullAccount;
use kunlun_common::redundant_channel::{run_reconnect_loop, AckModel, RedundantChannel, RedundantConfig};
use kunlun_common::redundant_tcp_server::{start_redundant_tcp_server, InboundPayload};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};
use kunlun_common::wire::link::{Hello, LinkUp, UpBody, LINK_PROTOCOL_VERSION};
use tokio::sync::mpsc;

fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn link_up_messages_flow_and_get_acked() {
    let addr = format!("127.0.0.1:{}", free_port());

    // server: decodes and commits each received payload
    let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
    tokio::spawn(start_redundant_tcp_server(addr.clone(), tx, 1, 5, "account "));

    // client: single slot, cumulative ack
    let cfg = RedundantConfig {
        channel_label: "account_link".into(),
        slot_count: 1,
        ack_model: AckModel::Cumulative,
        client_role: "dispatch".into(),
        shard_id: SHARD_ID_NONE,
        ..RedundantConfig::default()
    };
    let channel = RedundantChannel::new(
        ChannelId::new_v4(),
        Arc::new(TcpTransport::new(addr.clone())),
        cfg,
        None,
        None,
    );
    tokio::spawn(run_reconnect_loop(channel.clone(), 0));

    // send returns Err immediately (without entering the outbox) while no slot is connected,
    // so wait for the connection to come up first
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !channel.any_slot_up().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "client did not connect to the server in time"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let fa: FullAccount = "A0010000001".parse().unwrap();
    for i in 1..=3u64 {
        let msg = LinkUp {
            session_id: 0,
            full_account: if i == 1 { None } else { Some(fa) },
            body: if i == 1 {
                UpBody::Hello(Hello {
                    boot_id: 42,
                    protocol_version: LINK_PROTOCOL_VERSION,
                })
            } else {
                UpBody::ReplyForward(kunlun_common::ver11_protocol::build_for(i, &fa, b"8=FIX.4.4"))
            },
        };
        channel.send(Bytes::from(msg.encode().unwrap())).await.unwrap();
    }

    let mut received = Vec::new();
    for _ in 0..3 {
        let inbound = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("timed out waiting for the server to receive")
            .expect("server shut down");
        let decoded = LinkUp::decode(&inbound.payload).unwrap();
        inbound.committer.commit(inbound.seq).await.unwrap();
        received.push((inbound.seq, decoded));
    }
    assert_eq!(received.iter().map(|(s, _)| *s).collect::<Vec<_>>(), vec![1, 2, 3]);
    assert!(matches!(received[0].1.body, UpBody::Hello(Hello { boot_id: 42, .. })));
    assert!(matches!(received[2].1.body, UpBody::ReplyForward(_)));

    // the outbox should drain once the cumulative ack returns to the client
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while channel.outbox_depth().await > 0 {
        assert!(tokio::time::Instant::now() < deadline, "outbox did not drain in time");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(channel.last_acked(), 3);
}
