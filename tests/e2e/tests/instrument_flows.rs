//! The daily instrument master (商品档) across the cluster: the real kunlun-quote builds it from
//! recorded lists (`source = "file"`, `exdiv = "file"`) on a schedule whose clock only the test
//! moves, kunlun-data reads it from kunlun-quote's SQLite file, the gateway answers the client's
//! instrument pages (`0x23`/`0xA4`) and tells every logged-in connection of each version (market
//! notice kind 6), and kunlun-system answers the manager operations `instrument.days` and
//! `instrument.list`.
//!
//! (1) a start at 08:30 Shanghai time on a trading day publishes the pre-open version at once
//!     (limits computed from the previous close), which the SDK reads page by page
//!     (`instruments_all`, kunlun-data's pages cut at 5 rows) and the manager reads through
//!     kunlun-system;
//! (2) at 09:20 the confirmation publishes revision 2 with the source's values: the logged-in
//!     connection gets the notice, a page held to revision 1 is answered `changed`, a day without
//!     a version `not_found`, and both clients read the new values; at 16:30 revision 3 brings the
//!     industries of their own source (`industries = "file"`), which the later days keep;
//! (3) the next trading days' versions leave the newest three ready days and delete the older
//!     one;
//! (4) with `[instruments]` off the gateway rejects the client's request with 4004 and declares no
//!     `instruments` feature at kunlun-quote.
//!
//! Tests run one at a time; on failure the temporary directory is kept and its path is printed.

use std::time::Duration;

use anyhow::{ensure, Context, Result};
use kunlun_client::{
    instrument_label, instruments_notice, is_instruments_updated, Client, DayStatus, Event, Flags, InstrumentPhase,
    InstrumentSet, InstrumentsEnd, InstrumentsHead, InstrumentsRequest, InstrumentsResult, LimitSource,
    DEFAULT_MAX_INSTRUMENT_PAGES,
};
use kunlun_common::manager::model::InstrumentListView;
use kunlun_common::manager::ops::{InstrumentDays, InstrumentList};
use kunlun_common::market::Market;
use kunlun_e2e::cluster::free_port;
use kunlun_e2e::fake_quote::FakeQuote;
use kunlun_e2e::{serial, Cluster, ClusterOptions, InstrumentOptions, QuoteFiles, TestClient};
use kunlun_manager_client::ManagerClient;
use serde_json::Value;

const T: Duration = Duration::from_secs(30);
/// The first trading day of the scenario (a Thursday of the development holiday file).
const DAY: u32 = 20261112;
/// Rows of the recorded lists: four boards, delisted shares left out.
const ROWS: usize = 16;
/// kunlun-data's `[instruments] max_rows`.
const PAGE_ROWS: u32 = 5;

fn finish(cluster: Cluster, result: Result<()>) {
    if let Err(e) = result {
        let dir = cluster.keep();
        panic!("{e:#}\nservice logs and data retained at {}", dir.display());
    }
}

/// Wait until kunlun-quote's newest stored day is `day`, ready at `rev` with `phase`; returns its
/// `/admin/instruments` view.
async fn wait_published(cluster: &Cluster, day: u32, rev: u64, phase: &str) -> Result<Value> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let v = cluster.quote_get("/admin/instruments").await?;
        let d = &v["days"][0];
        if d["trading_day"] == day && d["status"] == "ready" && d["rev"] == rev && d["phase"] == phase {
            return Ok(v);
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "kunlun-quote never published {day} rev {rev} ({phase}): {v}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Read the newest ready day whole through the gateway until it is the revision `rev` of `day`;
/// returns the set and the sizes of its pages.
async fn read_all(sdk: &Client, day: u32, rev: u32) -> Result<(InstrumentSet, Vec<(usize, bool)>)> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let mut sizes = Vec::new();
        let set = sdk
            .instruments_all(Market::CnA, 0, DEFAULT_MAX_INSTRUMENT_PAGES, None, |p| {
                sizes.push((p.items.len(), p.has_more))
            })
            .await?;
        if set.is_complete() && set.trading_day == day && set.rev == rev {
            return Ok((set, sizes));
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "the gateway never served {day} rev {rev}: {:?} day {} rev {} rows {}",
            set.end,
            set.trading_day,
            set.rev,
            set.len()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Every page of a day through `instrument.list`, each asked for 2,000 rows; returns the pages.
async fn manager_pages(client: &ManagerClient, day: Option<u32>) -> Result<Vec<InstrumentListView>> {
    let mut pages: Vec<InstrumentListView> = Vec::new();
    loop {
        let (trading_day, rev, cursor) = match pages.last() {
            Some(p) => (Some(p.trading_day), Some(p.rev), p.next_cursor.clone()),
            None => (day, None, None),
        };
        let page = client
            .instrument_list(InstrumentList {
                trading_day,
                rev,
                cursor,
                limit: Some(2_000),
                ..InstrumentList::default()
            })
            .await?;
        ensure!(page.result == InstrumentsResult::Ok, "{page:?}");
        let more = page.has_more;
        pages.push(page);
        if !more {
            return Ok(pages);
        }
        ensure!(pages.len() <= 10, "too many pages: {pages:?}");
    }
}

/// The instrument master notices the connection received from position `from` on.
fn notices(client: &TestClient, from: usize) -> Vec<InstrumentsHead> {
    client
        .events()
        .into_iter()
        .skip(from)
        .filter_map(|e| match e {
            Event::MarketNotice(n) if is_instruments_updated(&n) => instruments_notice(&n),
            _ => None,
        })
        .collect()
}

/// Wait for the notice of `day` revision `rev` after position `from` of the connection's events.
async fn wait_notice(client: &TestClient, from: usize, day: u32, rev: u32) -> Result<InstrumentsHead> {
    let (_, ev) = client
        .wait_event(&format!("instrument master notice {day} rev {rev}"), T, from, |e| {
            matches!(e, Event::MarketNotice(n) if instruments_notice(n).is_some_and(|h| h.trading_day == day && h.rev == rev))
        }).await?;
    match ev {
        Event::MarketNotice(n) => {
            ensure!(
                n.kind == 6 && n.market == Some(Market::CnA) && n.symbol.is_empty(),
                "{n:?}"
            );
            instruments_notice(&n).context("an instrument master notice")
        }
        other => anyhow::bail!("not a notice: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_instrument_master_flows_from_quote_to_both_clients() {
    let _serial = serial().await;
    let opts = ClusterOptions {
        gateway: true,
        manager: true,
        quote: Some(QuoteFiles::default()),
        instruments: Some(InstrumentOptions {
            clock: "2026-11-12T08:30:00+08:00".into(),
            max_rows: PAGE_ROWS,
        }),
        ..ClusterOptions::default()
    };
    let cluster = Cluster::start(opts).await.expect("start cluster");
    let result = async {
        // (1) The start after 08:00 publishes the pre-open version at once.
        let v = wait_published(&cluster, DAY, 1, "preopen").await?;
        ensure!(
            v["enabled"] == true && v["source"] == "file" && v["exdiv"] == "file" && v["today"]["trading_day"] == DAY,
            "{v}"
        );
        let d = &v["days"][0];
        ensure!(
            d["rows"] == ROWS && d["limit_computed"] == ROWS && d["source"] == "file",
            "{d}"
        );

        let trader = cluster.internet_client().await.context("trading login")?;
        let sdk = trader.sdk().context("SDK client")?.clone();
        let (set, sizes) = read_all(&sdk, DAY, 1).await?;
        ensure!(
            sizes == [(5, true), (5, true), (5, true), (1, false)],
            "pages cut at kunlun-data's max_rows: {sizes:?}"
        );
        ensure!(
            set.end == InstrumentsEnd::Complete && set.len() == ROWS && set.total as usize == ROWS && set.restarts == 0,
            "{set:?}"
        );
        ensure!(
            set.phase == Some(InstrumentPhase::Preopen)
                && set.latest_day == DAY
                && set.latest_status == Some(DayStatus::Ready)
                && set.px_scale == 2,
            "{set:?}"
        );
        let codes: Vec<&str> = set.items.iter().map(|r| r.symbol.as_str()).collect();
        ensure!(codes.windows(2).all(|w| w[0] < w[1]), "rows in code order: {codes:?}");
        ensure!(
            !codes.iter().any(|c| ["601989", "000003", "000004"].contains(c)),
            "delisted shares are left out: {codes:?}"
        );
        let moutai = set.get("600519").context("600519")?;
        ensure!(
            (moutai.prev_close_m, moutai.limit_up_m, moutai.limit_down_m)
                == (Some(169_050), Some(185_955), Some(152_145)),
            "limits computed from the previous close: {moutai:?}"
        );
        ensure!(
            moutai.limit_source == LimitSource::Computed.as_u8()
                && moutai.limit_pct == 10
                && (moutai.min_qty, moutai.qty_step) == (100, 100),
            "{moutai:?}"
        );
        ensure!(
            set.label("600519") == "贵州茅台 (600519)" && set.label("EURUSD") == "EURUSD",
            "名称 (代码)"
        );
        ensure!(
            set.name("000002") == Some("万  科Ａ")
                && set.label("000002") == instrument_label("000002", Some("万  科Ａ")),
            "the name exactly as the source gives it"
        );
        let fresh = set.get("688827").context("688827")?;
        ensure!(
            fresh.flags == Flags::NEW_LISTING | Flags::NO_LIMIT && fresh.limit_up_m.is_none() && fresh.limit_pct == 0,
            "a listing within its days without a limit: {fresh:?}"
        );
        let exdiv = set.get("688777").context("688777")?;
        ensure!(
            exdiv.flags == Flags::EX_DIVIDEND && exdiv.prev_close_m == Some(7_254),
            "the ex-dividend reference price: {exdiv:?}"
        );
        ensure!(
            set.get("688981").is_some_and(|r| (r.min_qty, r.qty_step) == (200, 1)),
            "STAR order sizes"
        );

        // The head: the first page with one row.
        let head = sdk.instruments_head(Market::CnA).await?;
        ensure!(
            head.is_ok()
                && head.items.len() == 1
                && head.has_more
                && head.trading_day == DAY
                && head.rev == 1
                && head.total as usize == ROWS,
            "{head:?}"
        );

        // The manager reads the same day through kunlun-system.
        let (manager, _events) = cluster.manager_client().await?;
        let days = manager.instrument_days(InstrumentDays::default()).await?;
        ensure!(
            days.latest_day == DAY && days.latest_status == Some(DayStatus::Ready) && days.days.len() == 1,
            "{days:?}"
        );
        let first = &days.days[0];
        ensure!(
            (first.rev, first.phase, first.rows, first.limit_computed, first.attempts)
                == (1, Some(InstrumentPhase::Preopen), ROWS as u32, ROWS as u32, 1),
            "{first:?}"
        );
        let counts: Vec<(&str, u32)> = first.board_counts.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        ensure!(
            counts == [("chinext", 3), ("sse_main", 4), ("star", 4), ("szse_main", 5)],
            "{counts:?}"
        );
        ensure!(
            first.digest.as_deref().is_some_and(|d| d.starts_with("sha256:"))
                && first.source.as_deref() == Some("file"),
            "{first:?}"
        );
        let pages = manager_pages(&manager, None).await?;
        ensure!(
            pages.iter().map(|p| p.items.len()).collect::<Vec<_>>() == [5, 5, 5, 1],
            "{pages:?}"
        );
        let items: Vec<_> = pages.iter().flat_map(|p| p.items.iter()).collect();
        ensure!(
            items.iter().map(|r| r.symbol.as_str()).eq(codes.iter().copied()),
            "the same rows as the client's"
        );
        let m = items.iter().find(|r| r.symbol == "600519").context("600519")?;
        ensure!(
            (m.prev_close.as_deref(), m.limit_up.as_deref(), m.limit_down.as_deref())
                == (Some("1690.50"), Some("1859.55"), Some("1521.45")),
            "prices as decimal strings: {m:?}"
        );
        ensure!(
            m.name == "贵州茅台" && m.total_shares == Some(1_256_197_800) && m.industry.as_deref() == Some("酿酒行业"),
            "{m:?}"
        );

        // (2) 09:20: the confirmation, announced to the logged-in connection.
        let from = trader.events().len();
        ensure!(
            notices(&trader, 0).is_empty(),
            "no notice before the login's first publication: {:?}",
            notices(&trader, 0)
        );
        cluster.set_instruments_clock("2026-11-12T09:20:00+08:00")?;
        let notice = wait_notice(&trader, from, DAY, 2).await?;
        ensure!(
            notice.phase == InstrumentPhase::Confirmed && notice.rows as usize == ROWS,
            "{notice:?}"
        );
        let v = wait_published(&cluster, DAY, 2, "confirmed").await?;
        let mismatch = v["days"][0]["mismatch"].as_u64().unwrap_or_default();
        ensure!(
            mismatch > 0 && v["days"][0]["limit_computed"] == 0,
            "the source's values differ from the computed ones: {v}"
        );

        // A reading held to revision 1 is told to start over; a day without a version is not found.
        let held = sdk
            .instruments_page(
                &InstrumentsRequest::cna()
                    .with_day(DAY)
                    .with_rev(1)
                    .with_cursor("600000"),
            )
            .await?;
        ensure!(
            held.instruments_result() == Some(InstrumentsResult::Changed) && held.rev == 2 && held.items.is_empty(),
            "{held:?}"
        );
        let missing = sdk
            .instruments_page(&InstrumentsRequest::cna().with_day(20261111))
            .await?;
        ensure!(
            missing.instruments_result() == Some(InstrumentsResult::NotFound)
                && missing.latest_day == DAY
                && missing.latest_status() == Some(DayStatus::Ready),
            "{missing:?}"
        );
        let bad = sdk
            .instruments_page(&InstrumentsRequest::cna().with_day(20261131))
            .await?;
        ensure!(
            bad.instruments_result() == Some(InstrumentsResult::Invalid),
            "not a date: {bad:?}"
        );

        let (set, _) = read_all(&sdk, DAY, 2).await?;
        ensure!(
            set.phase == Some(InstrumentPhase::Confirmed) && set.len() == ROWS,
            "{set:?}"
        );
        let moutai = set.get("600519").context("600519")?;
        ensure!(
            (moutai.prev_close_m, moutai.limit_up_m, moutai.limit_down_m)
                == (Some(170_320), Some(187_352), Some(153_288)),
            "the source's base and limits: {moutai:?}"
        );
        ensure!(moutai.limit_source == LimitSource::Source.as_u8(), "{moutai:?}");

        let changed = manager
            .instrument_list(InstrumentList {
                trading_day: Some(DAY),
                rev: Some(1),
                cursor: Some("600000".into()),
                ..InstrumentList::default()
            })
            .await?;
        ensure!(
            changed.result == InstrumentsResult::Changed && changed.rev == 2 && changed.items.is_empty(),
            "{changed:?}"
        );
        let gone = manager
            .instrument_list(InstrumentList {
                trading_day: Some(20261111),
                ..InstrumentList::default()
            })
            .await?;
        ensure!(
            gone.result == InstrumentsResult::NotFound && gone.latest_day == DAY && gone.items.is_empty(),
            "{gone:?}"
        );
        let pages = manager_pages(&manager, Some(DAY)).await?;
        let m = pages
            .iter()
            .flat_map(|p| p.items.iter())
            .find(|r| r.symbol == "600519")
            .context("600519")?;
        ensure!(
            (m.prev_close.as_deref(), m.limit_up.as_deref(), m.limit_down.as_deref())
                == (Some("1703.20"), Some("1873.52"), Some("1532.88")),
            "{m:?}"
        );
        let days = manager
            .instrument_days(InstrumentDays {
                market: Some(Market::CnA),
            })
            .await?;
        ensure!(
            days.days[0].rev == 2
                && days.days[0].phase == Some(InstrumentPhase::Confirmed)
                && u64::from(days.days[0].mismatch) == mismatch
                && days.days[0].attempts == 2,
            "{days:?}"
        );

        // 16:30: the industries, read from their own source, as the day's next revision; until then a
        // row has the one its list names.
        ensure!(moutai.industry.as_deref() == Some("酿酒行业"), "{moutai:?}");
        let from = trader.events().len();
        cluster.set_instruments_clock("2026-11-12T16:30:00+08:00")?;
        let notice = wait_notice(&trader, from, DAY, 3).await?;
        ensure!(notice.phase == InstrumentPhase::Confirmed, "{notice:?}");
        let (set, _) = read_all(&sdk, DAY, 3).await?;
        let industry = |code: &str| set.get(code).and_then(|r| r.industry.clone());
        ensure!(
            industry("600519").as_deref() == Some("食品饮料·白酒")
                && industry("000001").as_deref() == Some("银行·股份制银行")
                && set.items.iter().all(|r| r.industry.is_some()),
            "{set:?}"
        );
        ensure!(
            set.get("600519")
                .is_some_and(|r| (r.prev_close_m, r.limit_up_m) == (moutai.prev_close_m, moutai.limit_up_m)),
            "everything else as it was"
        );

        // (3) The next trading days: each version is announced, and the newest three ready days
        // stay.
        for (at, day) in [
            ("2026-11-13T08:30:00+08:00", 20261113),
            ("2026-11-16T08:30:00+08:00", 20261116),
            ("2026-11-17T08:30:00+08:00", 20261117),
        ] {
            let from = trader.events().len();
            cluster.set_instruments_clock(at)?;
            let notice = wait_notice(&trader, from, day, 1).await?;
            ensure!(notice.phase == InstrumentPhase::Preopen, "{notice:?}");
            wait_published(&cluster, day, 1, "preopen").await?;
        }
        let days = manager.instrument_days(InstrumentDays::default()).await?;
        let kept: Vec<(u32, DayStatus)> = days.days.iter().map(|d| (d.trading_day, d.status)).collect();
        ensure!(
            kept == [
                (20261117, DayStatus::Ready),
                (20261116, DayStatus::Ready),
                (20261113, DayStatus::Ready)
            ],
            "the oldest ready day is deleted: {kept:?}"
        );
        let old = sdk.instruments_page(&InstrumentsRequest::cna().with_day(DAY)).await?;
        ensure!(
            old.instruments_result() == Some(InstrumentsResult::NotFound) && old.latest_day == 20261117,
            "{old:?}"
        );
        let (set, _) = read_all(&sdk, 20261117, 1).await?;
        ensure!(
            set.len() == ROWS && set.get("600519").and_then(|r| r.industry.as_deref()) == Some("食品饮料·白酒"),
            "the industries stay in every later version: {set:?}"
        );
        let seen: Vec<(u32, u32)> = notices(&trader, 0).iter().map(|h| (h.trading_day, h.rev)).collect();
        ensure!(
            seen == [(DAY, 2), (DAY, 3), (20261113, 1), (20261116, 1), (20261117, 1)],
            "one notice per version since the login: {seen:?}"
        );
        manager.close().await;
        Ok(())
    }
    .await;
    finish(cluster, result);
}

/// The example frames of the client protocol's documentation (`docs/protocols/client-v1.md`
/// §10.21) are what the encoders write.
#[test]
fn the_documented_instrument_frames_match_the_encoders() {
    use kunlun_common::instrument::wire::InstrumentItem;
    use kunlun_common::wire::client::{Downstream, InstrumentsRequest as WireRequest, InstrumentsResponse, Upstream};
    let account = "A0010000001".parse().expect("account");
    let request = |request_id: u32, trading_day: u32, rev: u32, cursor: &str| {
        Upstream::InstrumentsRequest(WireRequest {
            full_account: account,
            request_id,
            market: Market::CnA,
            trading_day,
            rev,
            cursor: cursor.into(),
            limit: 0,
        })
        .to_frame()
        .expect("encode")
    };
    let head = "0000001c23413030313030303030303100000007020000000000000000000000";
    assert_eq!(hex::encode(request(7, 0, 0, "")), head);
    let next = "000000222341303031303030303030310000000802013528f800000002063030303030310000";
    assert_eq!(hex::encode(request(8, DAY, 2, "000001")), next);
    let row = InstrumentItem {
        symbol: "000001".into(),
        exchange: 2,
        board: 3,
        status: 1,
        flags: Flags::NONE,
        limit_source: 2,
        limit_pct: 10,
        name: "平安银行".into(),
        prev_close_m: Some(1_171),
        limit_up_m: Some(1_288),
        limit_down_m: Some(1_054),
        min_qty: 100,
        qty_step: 100,
        list_date: 19910403,
        industry: Some("银行·股份制银行".into()),
    };
    let response = Downstream::InstrumentsResponse(InstrumentsResponse {
        request_id: 7,
        result: 0,
        market: 2,
        trading_day: DAY,
        rev: 2,
        phase: 2,
        total: 5310,
        latest_day: DAY,
        latest_status: 2,
        published_us: 1_794_446_400_000_000,
        px_scale: 2,
        items: vec![row],
        next_cursor: "000001".into(),
        has_more: true,
    });
    let page = concat!(
        "00000085a40000000700020135",
        "28f80000000202000014be013528f8020006600a1c3d900002",
        "00010057063030303030310203010000020a0ce5b9b3e5ae89e993b6e8a18c",
        "0000000000000493000000000000050800000000000004",
        "1e000000640000006401",
        "2fcf0317e993b6e8a18cc2b7e882a1e4bbbde588b6e993b6e8a18c",
        "0630303030303101"
    );
    assert_eq!(hex::encode(response.to_frame().expect("encode")), page);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_the_instrument_master_the_gateway_answers_4004() {
    let _serial = serial().await;
    let quote = FakeQuote::start(free_port()).await.expect("fake quote");
    let opts = ClusterOptions {
        gateway: true,
        gateway_market: Some(quote.port()),
        ..ClusterOptions::default()
    };
    let cluster = Cluster::start(opts).await.expect("start cluster");
    let result = async {
        let trader = cluster.internet_client().await.context("trading login")?;
        let sdk = trader.sdk().context("SDK client")?.clone();
        let head = sdk.instruments_head(Market::CnA).await?;
        ensure!(
            head.reject_code == 4004 && head.not_served() && head.items.is_empty(),
            "{head:?}"
        );
        let set = sdk
            .instruments_all(Market::CnA, 0, DEFAULT_MAX_INSTRUMENT_PAGES, None, |_| {})
            .await?;
        ensure!(set.not_served() && set.is_empty() && !set.is_complete(), "{set:?}");
        // The gateway's K22 link declares no instruments feature.
        let deadline = tokio::time::Instant::now() + T;
        while !quote.controls().iter().any(|c| c.subscriber == "gateway") {
            ensure!(
                tokio::time::Instant::now() < deadline,
                "the gateway never synced at the quote service"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let controls = quote.controls();
        ensure!(
            controls
                .iter()
                .filter(|c| c.subscriber == "gateway")
                .all(|c| !c.has_feature("instruments")),
            "{controls:?}"
        );
        Ok(())
    }
    .await;
    finish(cluster, result);
}
