//! K27: kunlun-system's queries on the K14 listener, limited to the fund scope each carries.
//!
//! A mock reply sends the reports of the design's example 4 (fund `A001`: accounts
//! `A0010000001`, `A0010000002`; fund `B002`: `B0020000003`) with the mark fixed at 108. A mock
//! kunlun-system asks over a `position_admin` channel: every level, the lots and the cash answer
//! only rows of the funds in the query's scope, a `total` row of a limited scope adds up the
//! funds inside it, an account outside the scope is `invalid`, and a payload that is not a K27
//! query is refused. Symbol rows carry the round of their track with its liquidation cost, and the
//! drawdown window of the round.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use kunlun_common::position::admin::{AdminResult, CashQuery, LotsQuery, PnlQuery, PositionFilter};
use kunlun_common::position::{
    Amount, CashSums, DrawdownWindow, FundScope, IntradaySum, PnlLevel, PositionAdminAnswer, PositionAdminQuery,
};
use kunlun_common::redundant_channel::{run_reconnect_loop, AckModel, RedundantChannel, RedundantConfig};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};
use kunlun_position::app::{run_with_clock, PositionError, ShutdownReport};
use kunlun_position::config::PositionConfig;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use common::*;

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn config(dir: &Path, intake: u16, admin: u16) -> PositionConfig {
    let text = format!(
        "[position]\ndata_dir = '{data}'\nwal_initial_mb = 1\nsnapshot_interval_ms = 60000\nverify_interval_ms = 100\nmetrics_interval_ms = 0\n\n\
         [intake]\nbind = \"127.0.0.1:{intake}\"\nallowed_peers = [\"127.0.0.1\"]\n\n\
         [admin]\nbind = \"127.0.0.1:{admin}\"\n\n\
         [marks]\nmanual_file = 'marks.toml'\nmanual_reload_ms = 50\n\n\
         [rollover]\nday_check_interval_ms = 50\ngrace_ms = 0\n\n\
         [bars]\nenabled = false\n\n\
         [shutdown]\ngrace_ms = 2000\n\n\
         [redundant_channel.overrides.position_intake]\nack_batch_size = 1\nack_batch_interval_ms = 5\n",
        data = dir.join("data").display().to_string().replace('\\', "/")
    );
    let path = dir.join("position.toml");
    std::fs::write(&path, text).unwrap();
    kunlun_position::app::bootstrap::load_config(&path).unwrap()
}

async fn channel(port: u16, label: &str, role: &str) -> Arc<RedundantChannel<TcpTransport>> {
    let cfg = RedundantConfig {
        channel_label: label.into(),
        slot_count: 1,
        ack_model: AckModel::Cumulative,
        client_role: role.into(),
        shard_id: SHARD_ID_NONE,
        reconnect_backoff_initial_us: 20_000,
        reconnect_backoff_max_us: 200_000,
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

async fn wait_ready(port: u16) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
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

    async fn stop(mut self) {
        let _ = self.stop.take().unwrap().send(());
        tokio::time::timeout(Duration::from_secs(10), self.join)
            .await
            .expect("shutdown timed out")
            .unwrap()
            .unwrap();
    }
}

fn a(s: &str) -> Amount {
    s.parse().unwrap()
}

fn only(codes: &[&str]) -> FundScope {
    FundScope::Only(codes.iter().map(|c| c.to_string()).collect())
}

async fn ask(ch: &Arc<RedundantChannel<TcpTransport>>, q: &PositionAdminQuery) -> PositionAdminAnswer {
    let reply = ch
        .send_request(Bytes::from(q.encode().unwrap()), Duration::from_secs(10))
        .await
        .expect("position answers");
    let answer = PositionAdminAnswer::decode(&reply).unwrap();
    assert_eq!(answer.request_id, q.request_id());
    answer
}

fn pnl(request_id: u64, level: PnlLevel, funds: FundScope, filter: PositionFilter) -> PositionAdminQuery {
    PositionAdminQuery::Pnl(PnlQuery {
        request_id,
        level,
        funds,
        filter,
    })
}

/// (day_pnl, fee, day_net, realized, unrealized) of a row.
fn five(r: &kunlun_common::position::admin::PnlRow) -> [Amount; 5] {
    [
        r.figures.day_pnl,
        r.figures.fee,
        r.figures.day_net,
        r.figures.realized,
        r.figures.unrealized,
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn system_queries_see_only_their_funds() {
    let dir = tempfile::tempdir().unwrap();
    let (intake, admin) = (free_port(), free_port());
    let clock = TestClock::at(T0);
    std::fs::write(
        dir.path().join("marks.toml"),
        "[[mark]]\nmarket = \"cna\"\nsymbol = \"600519\"\nprice = \"108.00\"\n",
    )
    .unwrap();
    let svc = Service::start(config(dir.path(), intake, admin), &clock);
    wait_ready(admin).await;
    let system = channel(intake, "position_admin", "system  ").await;

    // Before any report: empty answers with the trading days.
    let empty = ask(
        &system,
        &pnl(1, PnlLevel::Fund, FundScope::All, PositionFilter::default()),
    )
    .await;
    assert_eq!((empty.result, empty.rows.len()), (AdminResult::Ok, 0));
    assert_eq!(empty.trading_days.get("cna"), Some(&Some(20261030)));
    assert!(empty.as_of_us > 0);

    let reply = channel(intake, "reply_position", "reply   ").await;
    let reports = example_4_reports();
    for (i, out) in reports.iter().enumerate() {
        let seq = i as u64 + 1;
        reply.send(payload(out, 1000 + seq, seq, false)).await.unwrap();
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let t = ask(
            &system,
            &pnl(2, PnlLevel::Total, FundScope::All, PositionFilter::default()),
        )
        .await;
        if t.rows.first().is_some_and(|r| r.figures.day_pnl == a("21500")) {
            assert_eq!((t.rows[0].funds, t.rows[0].accounts), (Some(2), Some(3)));
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the reports and the mark of 108 never applied: {t:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Fund level: A001 only, with the admin interface's figures.
    let b = ask(
        &system,
        &pnl(3, PnlLevel::Fund, only(&["A001"]), PositionFilter::default()),
    )
    .await;
    assert_eq!(b.rows.len(), 1, "{b:?}");
    assert_eq!(
        (
            b.rows[0].node_key.as_str(),
            b.rows[0].fund.as_deref(),
            b.rows[0].accounts
        ),
        ("F|A001", Some("A001"), Some(2))
    );
    assert_eq!(
        five(&b.rows[0]),
        [a("21000"), a("523"), a("20477"), a("9790"), a("10687")]
    );
    let both = ask(
        &system,
        &pnl(4, PnlLevel::Fund, FundScope::All, PositionFilter::default()),
    )
    .await;
    assert_eq!(
        both.rows.iter().map(|r| r.node_key.as_str()).collect::<Vec<_>>(),
        ["F|A001", "F|B002"]
    );
    // The fund row carries the summary of its day: its accounts' cash (the fills alone, no
    // transfer), the day's fills matched and added up at the mark of 108 (A0010000001: 1,000 of
    // 100 sold at 110, 2,000 left at 206,000; A0010000002: 1,000 at 107 left), and Friday a
    // trading day.
    let f = &b.rows[0];
    assert_eq!(
        f.cash,
        Some(CashSums {
            transfers: Amount::ZERO,
            flows: a("-303523"),
            cash: a("-303523")
        })
    );
    assert_eq!(
        f.intraday_sum,
        Some(IntradaySum {
            realized: a("10000"),
            unrealized: a("11000"),
            partial: false
        })
    );
    assert_eq!(f.session, Some(true));

    // The total of a limited scope is the sum of its funds.
    let t = ask(
        &system,
        &pnl(5, PnlLevel::Total, only(&["B002"]), PositionFilter::default()),
    )
    .await;
    assert_eq!(t.rows.len(), 1);
    assert_eq!(five(&t.rows[0]), [a("500"), a("54.5"), a("445.5"), a("0"), a("445.5")]);
    assert_eq!(
        (t.rows[0].funds, t.rows[0].accounts, t.rows[0].fund.as_deref()),
        (Some(1), Some(1), None)
    );
    let none = ask(&system, &pnl(6, PnlLevel::Total, only(&[]), PositionFilter::default())).await;
    assert!(none.rows.is_empty(), "an empty scope sees nothing: {none:?}");

    // Account, symbol and order levels.
    let accts = ask(
        &system,
        &pnl(7, PnlLevel::Account, only(&["A001"]), PositionFilter::default()),
    )
    .await;
    let keys: Vec<String> = accts.rows.iter().map(|r| r.full_account.unwrap().to_string()).collect();
    assert_eq!(keys, ["A0010000001", "A0010000002"]);
    assert_eq!(
        five(&accts.rows[0]),
        [a("20000"), a("416"), a("19584"), a("9790"), a("9794")]
    );
    let syms = ask(
        &system,
        &pnl(8, PnlLevel::Symbol, only(&["B002"]), PositionFilter::default()),
    )
    .await;
    assert_eq!(
        syms.rows.iter().map(|r| r.node_key.as_str()).collect::<Vec<_>>(),
        ["S|B0020000003|600519|0"]
    );
    assert_eq!(syms.rows[0].extra["qty"], -500);
    // A symbol row carries the round of its track: the short of B0020000003 has no close yet;
    // A0010000001 sold 1,000 of its 2,000 at 110 with a fee of 110.
    let s = &syms.rows[0];
    assert_eq!(
        (
            s.lc.as_deref(),
            s.lc_qty,
            s.round_since_day,
            s.ended_lc.as_deref(),
            s.ended_qty
        ),
        (None, Some(0), Some(20261030), None, Some(0))
    );
    // Every track traded today: the active ones are all of them.
    let active = ask(
        &system,
        &pnl(
            17,
            PnlLevel::Symbol,
            FundScope::All,
            PositionFilter {
                active_only: true,
                ..PositionFilter::default()
            },
        ),
    )
    .await;
    let every = ask(
        &system,
        &pnl(18, PnlLevel::Symbol, FundScope::All, PositionFilter::default()),
    )
    .await;
    assert_eq!((active.result, active.rows.len()), (AdminResult::Ok, 3));
    assert_eq!(active.rows, every.rows);
    let one = ask(
        &system,
        &pnl(
            16,
            PnlLevel::Symbol,
            only(&["A001"]),
            PositionFilter {
                account: Some(fa("A0010000001")),
                ..PositionFilter::default()
            },
        ),
    )
    .await;
    let s = &one.rows[0];
    assert_eq!(
        (
            s.lc.as_deref(),
            s.lc_qty,
            s.round_since_day,
            s.ended_lc.as_deref(),
            s.ended_qty
        ),
        (Some("109.890000"), Some(1000), Some(20261030), None, Some(0))
    );
    assert_eq!(
        (
            &s.extra["lc_amt"],
            &s.extra["lc_fee"],
            &s.extra["lc_tax"],
            &s.extra["avg_cost"]
        ),
        (
            &serde_json::json!("110000"),
            &serde_json::json!("110"),
            &serde_json::json!("0"),
            &serde_json::json!("103.103000")
        )
    );
    // Other levels have no round.
    assert!(b
        .rows
        .iter()
        .chain(&accts.rows)
        .all(|r| r.lc.is_none() && r.lc_qty.is_none() && r.round_since_day.is_none() && r.ended_qty.is_none()));
    // Symbol rows carry the drawdown window of their round with the row's mark as its point: the
    // short of B0020000003 from 109 (fee 54.50) is at 54,445.50 − 54,000 at 108, its high. Its
    // account's fills made a cash record without deposits. The accounts, funds, and the total
    // have no window before their first close.
    let s = &syms.rows[0];
    let w = DrawdownWindow {
        since_day: 20261030,
        base: Amount::ZERO,
        peak: a("445.5"),
        mdd: Amount::ZERO,
    };
    assert_eq!(
        (s.drawdown_window(), s.mdd_capital, s.ended_mdd, s.ended_round_pnl),
        (Some(w), Some(Amount::ZERO), None, None)
    );
    assert!(b
        .rows
        .iter()
        .chain(&accts.rows)
        .chain(&t.rows)
        .all(|r| r.drawdown_window().is_none() && r.mdd_capital.is_none()));
    let orders = ask(
        &system,
        &pnl(9, PnlLevel::Order, only(&["B002"]), PositionFilter::default()),
    )
    .await;
    assert!(
        !orders.rows.is_empty() && orders.rows.iter().all(|r| r.fund.as_deref() == Some("B002")),
        "{orders:?}"
    );
    let filtered = ask(
        &system,
        &pnl(
            10,
            PnlLevel::Account,
            only(&["A001"]),
            PositionFilter {
                account: Some(fa("A0010000002")),
                ..PositionFilter::default()
            },
        ),
    )
    .await;
    assert_eq!(filtered.rows.len(), 1);

    // Lots and cash.
    let lots = ask(
        &system,
        &PositionAdminQuery::Lots(LotsQuery {
            request_id: 11,
            funds: only(&["A001"]),
            filter: PositionFilter::default(),
        }),
    )
    .await;
    assert_eq!(lots.lots.len(), 3, "{lots:?}");
    assert!(lots.lots.iter().all(|l| l.fund == "A001"));
    let lots = ask(
        &system,
        &PositionAdminQuery::Lots(LotsQuery {
            request_id: 12,
            funds: only(&["B002"]),
            filter: PositionFilter::default(),
        }),
    )
    .await;
    assert_eq!((lots.lots.len(), lots.lots[0].qty), (1, -500));
    let cash = ask(
        &system,
        &PositionAdminQuery::Cash(CashQuery {
            request_id: 13,
            funds: only(&["A001"]),
            account: None,
            ccy: None,
        }),
    )
    .await;
    let rows: Vec<(String, String)> = cash
        .cash
        .iter()
        .map(|c| (c.full_account.to_string(), c.cash.to_string()))
        .collect();
    // A0010000001: −200,200 − 106,106 + 109,890; A0010000002: −107,107.
    assert_eq!(
        rows,
        [
            ("A0010000001".to_string(), "-196416".to_string()),
            ("A0010000002".to_string(), "-107107".to_string())
        ]
    );
    assert!(cash
        .cash
        .iter()
        .all(|c| c.recallable == Amount::ZERO && c.transfers == Amount::ZERO));
    let all_cash = ask(
        &system,
        &PositionAdminQuery::Cash(CashQuery {
            request_id: 14,
            funds: FundScope::All,
            account: None,
            ccy: None,
        }),
    )
    .await;
    assert_eq!(all_cash.cash.len(), 3);
    assert_eq!(all_cash.cash[2].cash, a("54445.5"));

    // An account outside the scope is invalid; a payload that is not a query is refused.
    let outside = [
        b"\x17".as_slice(),
        br#"{"kind":"pnl","request_id":15,"level":"account","funds":{"only":["A001"]},"account":"B0020000003"}"#,
    ]
    .concat();
    let reply = system
        .send_request(Bytes::from(outside), Duration::from_secs(10))
        .await
        .unwrap();
    let invalid = PositionAdminAnswer::decode(&reply).unwrap();
    assert_eq!((invalid.request_id, invalid.result), (15, AdminResult::Invalid));
    assert!(invalid.detail.contains("outside the fund scope"), "{}", invalid.detail);
    let garbage = system
        .send_request(Bytes::from_static(b"\x17{not json"), Duration::from_secs(10))
        .await;
    assert!(garbage.is_err(), "refused with an error status");

    let (_, metrics) = http_get(admin, "/metrics").await;
    let answered: u64 = metrics
        .lines()
        .find_map(|l| l.strip_prefix("kunlun_position_system_queries_total "))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or_else(|| panic!("{metrics}"));
    assert!(answered >= 15, "{metrics}");
    assert!(
        metrics.contains("kunlun_position_system_query_errors_total 2"),
        "the invalid query and the refused payload: {metrics}"
    );
    svc.stop().await;
}
