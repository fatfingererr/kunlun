//! Vectors of the instrument master: price limits and reference prices measured on the sources,
//! the flags of short names, the text `名称 (代码)`, the client wire of rows and pages, the data
//! queries and their pages.

use chrono::{Datelike, NaiveDate};

use super::wire::{InstrumentItem, NO_PRICE, ROW_FIXED_LEN};
use super::*;
use crate::account_id::FullAccount;
use crate::data_query::instrument::{
    InstrumentDays, InstrumentDaysQuery, InstrumentsPage, InstrumentsQuery, InstrumentsResult, PageHead,
    INSTRUMENTS_DEFAULT_LIMIT, INSTRUMENTS_MAX_LIMIT, INSTRUMENTS_MAX_PAGE_BYTES,
};
use crate::data_query::{DataQuery, DataQueryError};
use crate::market::{Market, Price};
use crate::wire::client::{
    decode_frame, Downstream, InstrumentsRequest, InstrumentsResponse, MarketNoticeKind, MsgType, Upstream,
    MAX_FRAME_LEN,
};
use crate::wire::codec::{Reader, WireError};

fn cfg() -> LimitCfg {
    LimitCfg::default()
}

fn st() -> Flags {
    Flags::RISK_WARNING
}

fn star_st() -> Flags {
    Flags::RISK_WARNING | Flags::DELISTING_RISK
}

/// Code, board, flags, trading day of the listing, base price, expected limits.
type Vector = (&'static str, Board, Flags, Option<u32>, i64, Option<(i64, i64, u8)>);

/// The limits the sources published (codes, boards, flags and base prices as they gave them).
#[test]
fn price_limits_match_the_sources() {
    let cases: [Vector; 12] = [
        (
            "000001",
            Board::SzseMain,
            Flags::NONE,
            None,
            1171,
            Some((1288, 1054, 10)),
        ),
        ("000010", Board::SzseMain, star_st(), None, 112, Some((123, 101, 10))),
        ("000056", Board::SzseMain, star_st(), None, 176, Some((194, 158, 10))),
        ("000488", Board::SzseMain, st(), None, 187, Some((206, 168, 10))),
        ("600000", Board::SseMain, Flags::NONE, None, 1017, Some((1119, 915, 10))),
        (
            "300750",
            Board::Chinext,
            Flags::NONE,
            None,
            24666,
            Some((29599, 19733, 20)),
        ),
        ("688981", Board::Star, Flags::NONE, None, 10931, Some((13117, 8745, 20))),
        (
            "688777",
            Board::Star,
            Flags::EX_DIVIDEND,
            None,
            7254,
            Some((8705, 5803, 20)),
        ),
        ("920002", Board::Bse, Flags::NONE, None, 5058, Some((6575, 3541, 30))),
        ("920306", Board::Bse, Flags::NONE, None, 714, Some((928, 500, 30))),
        (
            "001381",
            Board::SzseMain,
            Flags::NONE,
            Some(8),
            4142,
            Some((4556, 3728, 10)),
        ),
        ("688827", Board::Star, Flags::NEW_LISTING, Some(3), 10810, None),
    ];
    for (symbol, board, flags, ipo, base, want) in cases {
        assert_eq!(board_of(symbol), Some(board), "{symbol}");
        assert_eq!(limits_m(board, flags, ipo, base, &cfg()), want, "{symbol}");
    }
    // The ex-dividend base: 72.64 with 1 CNY per 10 shares is 72.54; the close itself would give
    // wrong limits.
    let ref_m = reference_price_m(7264, 2, Price::new(1, 0).unwrap(), Price::ZERO).unwrap();
    assert_eq!(ref_m, 7254);
    assert_eq!(
        limits_m(Board::Star, Flags::EX_DIVIDEND, None, ref_m, &cfg()),
        Some((8705, 5803, 20))
    );
    assert_eq!(
        limits_m(Board::Star, Flags::NONE, None, 7264, &cfg()),
        Some((8717, 5811, 20))
    );
    // A rule changed back in the configuration only.
    let five = LimitCfg {
        main_risk_warning: 5,
        ..cfg()
    };
    assert_eq!(limits_m(Board::SzseMain, st(), None, 112, &five), Some((118, 106, 5)));
    assert_eq!(
        limits_m(Board::SseMain, star_st(), None, 112, &five),
        Some((118, 106, 5))
    );
    assert_eq!(
        limits_m(Board::Star, st(), None, 10931, &five),
        Some((13117, 8745, 20)),
        "the main-board rule only"
    );
    assert_eq!(
        limits_m(Board::Chinext, star_st(), None, 24666, &five).map(|l| l.2),
        Some(20)
    );
    assert_eq!(limits_m(Board::Bse, st(), None, 714, &five).map(|l| l.2), Some(30));
}

#[test]
fn listings_without_a_limit() {
    // The first five trading days on the main boards, STAR and ChiNext, the first day on BSE.
    for board in [Board::SseMain, Board::SzseMain, Board::Star, Board::Chinext] {
        for day in 1..=5 {
            assert_eq!(
                limits_m(board, Flags::NEW_LISTING, Some(day), 1000, &cfg()),
                None,
                "{board} day {day}"
            );
        }
        assert!(
            limits_m(board, Flags::NONE, Some(6), 1000, &cfg()).is_some(),
            "{board} day 6"
        );
    }
    assert_eq!(limits_m(Board::Bse, Flags::NEW_LISTING, Some(1), 1000, &cfg()), None);
    assert_eq!(
        limits_m(Board::Bse, Flags::NONE, Some(2), 1000, &cfg()),
        Some((1300, 700, 30))
    );
    // Day 0 (before the listing) and an unknown listing keep the limits; a base that is not
    // positive has none.
    assert!(limits_m(Board::SseMain, Flags::NONE, Some(0), 1000, &cfg()).is_some());
    assert_eq!(limits_m(Board::SseMain, Flags::NONE, None, 0, &cfg()), None);
    assert_eq!(limits_m(Board::SseMain, Flags::NONE, None, -5, &cfg()), None);
    // The lower limit is at least one tick.
    assert_eq!(limits_m(Board::Bse, Flags::NONE, None, 1, &cfg()), Some((1, 1, 30)));
    assert_eq!(cfg().ipo_free_days(Board::Bse), 1);
    assert_eq!(
        cfg().pct(Board::SseMain, Flags::DELISTING_RISK),
        10,
        "*ST without the ST bit keeps the board's rule"
    );
    // Which trading day of its listing a day is (the day is a Thursday).
    let weekdays = |d: NaiveDate| d.weekday().number_from_monday() <= 5;
    let d = |y, m, day| NaiveDate::from_ymd_opt(y, m, day).unwrap();
    assert_eq!(
        listing_day_index(d(2026, 11, 3), d(2026, 11, 12), &weekdays),
        Some(8),
        "001381"
    );
    assert_eq!(
        listing_day_index(d(2026, 11, 10), d(2026, 11, 12), &weekdays),
        Some(3),
        "688827"
    );
    assert_eq!(listing_day_index(d(2026, 11, 12), d(2026, 11, 12), &weekdays), Some(1));
    assert_eq!(
        listing_day_index(d(2026, 11, 6), d(2026, 11, 9), &weekdays),
        Some(2),
        "over a weekend"
    );
    assert_eq!(
        listing_day_index(d(2026, 11, 13), d(2026, 11, 12), &weekdays),
        None,
        "not listed yet"
    );
    assert_eq!(
        listing_day_index(d(1991, 4, 3), d(2026, 11, 12), &weekdays),
        None,
        "long listed"
    );
    let holiday = |x: NaiveDate| weekdays(x) && x != d(2026, 11, 11);
    assert_eq!(listing_day_index(d(2026, 11, 10), d(2026, 11, 12), &holiday), Some(2));
}

#[test]
fn reference_prices() {
    let p = |m, s| Price::new(m, s).unwrap();
    // Cash only, with decimals finer than the price.
    assert_eq!(
        reference_price_m(1000, 2, p(754, 3), Price::ZERO),
        Some(992),
        "10.00 - 0.0754 = 9.9246"
    );
    assert_eq!(
        reference_price_m(1000, 2, p(115, 2), Price::ZERO),
        Some(989),
        "10.00 - 0.115 = 9.885, half up"
    );
    // Bonus shares: 10 for 10 halves the price; with cash first taken off.
    assert_eq!(reference_price_m(2000, 2, Price::ZERO, p(10, 0)), Some(1000));
    assert_eq!(
        reference_price_m(2000, 2, p(2, 0), p(5, 0)),
        Some(1320),
        "(200 - 2) / 15 = 13.20"
    );
    assert_eq!(reference_price_m(1000, 2, Price::ZERO, Price::ZERO), Some(1000));
    // Nothing usable.
    assert_eq!(reference_price_m(0, 2, p(1, 0), Price::ZERO), None);
    assert_eq!(
        reference_price_m(100, 2, p(10, 0), Price::ZERO),
        None,
        "the cash takes the whole price"
    );
    assert_eq!(reference_price_m(100, 2, p(-1, 0), Price::ZERO), None);
    assert_eq!(reference_price_m(i64::MAX, 18, p(1, 18), p(1, 18)), None, "overflow");
    assert_eq!(round_half_up_div(5, 2), 3);
    assert_eq!(round_half_up_div(-5, 2), -2);
    assert_eq!(round_half_up_div(128810, 100), 1288);
    assert_eq!(round_half_up_div(105390, 100), 1054);
}

#[test]
fn flags_of_short_names() {
    let cases = [
        ("*ST美丽", star_st()),
        ("ST海王", st()),
        ("ST晨鸣", st()),
        ("S*ST前锋", star_st()),
        ("SST华新", st()),
        ("国华退", Flags::DELISTING_PERIOD),
        ("退市观典", Flags::DELISTING_PERIOD),
        ("C钶锐", Flags::NEW_LISTING),
        ("N菊乐", Flags::NEW_LISTING),
        ("XD方盛制", Flags::EX_DIVIDEND),
        ("XR某某", Flags::EX_RIGHTS),
        ("DR某某", Flags::EX_DIVIDEND | Flags::EX_RIGHTS),
        ("粤芯半导-U", Flags::UNPROFITABLE),
        ("燧原科技-U", Flags::UNPROFITABLE),
        ("某某科技-W", Flags::WEIGHTED_VOTING),
        ("某某-UW", Flags::UNPROFITABLE | Flags::WEIGHTED_VOTING),
        ("万  科Ａ", Flags::NONE),
        ("贵州茅台", Flags::NONE),
        ("TCL科技", Flags::NONE),
        ("PT金田A", Flags::NONE),
        ("XD*ST某", Flags::EX_DIVIDEND | star_st()),
    ];
    for (name, want) in cases {
        assert_eq!(flags_from_name(name), want, "{name}");
    }
    let f = Flags::RISK_WARNING | Flags::NO_LIMIT;
    assert_eq!(
        (f.bits(), f.names(), f.to_string()),
        (
            257,
            vec!["risk_warning", "no_limit"],
            "risk_warning,no_limit".to_string()
        )
    );
    assert_eq!(
        Flags(0x8001).to_string(),
        "risk_warning,0x8000",
        "unknown bits are kept"
    );
    assert_eq!(Flags::NONE.to_string(), "-");
    assert!(f.contains(Flags::NO_LIMIT) && !f.contains(Flags::NEW_LISTING) && f.without(Flags::NO_LIMIT) == st());
    assert_eq!(serde_json::to_string(&f).unwrap(), "257");
    for (flag, name) in Flags::ALL {
        assert_eq!(Flags::from_name(name), Some(flag));
    }
    assert_eq!(Flags::from_name("halted"), None);
}

#[test]
fn labels_keep_the_whole_name() {
    assert_eq!(instrument_label("600519", Some("贵州茅台")), "贵州茅台 (600519)");
    assert_eq!(instrument_label("000002", Some("万  科Ａ")), "万  科Ａ (000002)");
    assert_eq!(instrument_label("301660", Some("粤芯半导-U")), "粤芯半导-U (301660)");
    assert_eq!(instrument_label("000010", Some("*ST美丽")), "*ST美丽 (000010)");
    assert_eq!(instrument_label("600519", None), "600519");
    assert_eq!(instrument_label("600519", Some("")), "600519");
    assert_eq!(instrument_label("600519", Some("  ")), "600519");
    assert_eq!(instrument_label("EURUSD", None), "EURUSD");
    // A caller appends the trading kind after one space.
    assert_eq!(
        format!("{} 融资", instrument_label("600519", Some("贵州茅台"))),
        "贵州茅台 (600519) 融资"
    );
    assert_eq!(row("600519", "贵州茅台").label(), "贵州茅台 (600519)");
}

#[test]
fn boards_and_codes() {
    let cases = [
        ("600519", Some(Board::SseMain)),
        ("601318", Some(Board::SseMain)),
        ("603998", Some(Board::SseMain)),
        ("605499", Some(Board::SseMain)),
        ("688981", Some(Board::Star)),
        ("689009", Some(Board::Star)),
        ("000001", Some(Board::SzseMain)),
        ("001381", Some(Board::SzseMain)),
        ("002594", Some(Board::SzseMain)),
        ("003816", Some(Board::SzseMain)),
        ("300750", Some(Board::Chinext)),
        ("301660", Some(Board::Chinext)),
        ("302132", Some(Board::Chinext)),
        ("920002", Some(Board::Bse)),
        ("833994", None),
        ("900901", None),
        ("200002", None),
        ("510300", None),
        ("60051", None),
        ("EURUSD", None),
    ];
    for (symbol, want) in cases {
        assert_eq!(board_of(symbol), want, "{symbol}");
    }
    for b in Board::ALL {
        assert_eq!(Board::from_u8(b.as_u8()), Some(b));
        assert_eq!(Board::parse(b.as_str()), Some(b));
        assert_eq!(serde_json::to_value(b).unwrap(), b.as_str());
    }
    assert_eq!(
        Board::DEFAULT.iter().map(|b| b.as_str()).collect::<Vec<_>>(),
        ["sse_main", "star", "szse_main", "chinext"]
    );
    assert!(serde_json::from_str::<Board>("\"nasdaq\"").is_err());
    assert_eq!(
        (Board::Star.exchange(), Board::Chinext.exchange(), Board::Bse.exchange()),
        (
            InstrumentExchange::Sse,
            InstrumentExchange::Szse,
            InstrumentExchange::Bse
        )
    );
    assert_eq!(
        (InstrumentExchange::Sse.exchange(), InstrumentExchange::Bse.exchange()),
        (Some(crate::market::Exchange::Sse), None)
    );
    assert_eq!(
        (
            order_sizes(Board::SseMain),
            order_sizes(Board::Star),
            order_sizes(Board::Chinext),
            order_sizes(Board::Bse)
        ),
        ((100, 100), (200, 1), (100, 100), (100, 1))
    );
    assert_eq!(DayStatus::NonTrading.as_str(), "non_trading");
    assert_eq!(serde_json::to_value(DayStatus::NonTrading).unwrap(), "non_trading");
    assert_eq!(
        serde_json::from_value::<InstrumentPhase>(serde_json::json!("confirmed")).unwrap(),
        InstrumentPhase::Confirmed
    );
    for (v, code) in [
        (DayStatus::Pending, 1),
        (DayStatus::Ready, 2),
        (DayStatus::Failed, 3),
        (DayStatus::NonTrading, 4),
    ] {
        assert_eq!((v.as_u8(), DayStatus::from_u8(code)), (code, Some(v)));
    }
    assert_eq!(
        (InstrumentPhase::from_u8(0), InstrumentPhase::Manual.as_u8()),
        (None, 3)
    );
    assert_eq!(
        (
            InstrumentStatus::Pending.as_u8(),
            LimitSource::Source.as_u8(),
            LimitSource::parse("computed")
        ),
        (3, 2, Some(LimitSource::Computed))
    );
    assert_eq!(day_number(NaiveDate::from_ymd_opt(2026, 11, 12).unwrap()), 20261112);
    assert_eq!(day_of_number(20261112), NaiveDate::from_ymd_opt(2026, 11, 12));
    assert_eq!(
        (
            day_of_number(20261131),
            day_of_number(0),
            day_of_number(99_991_231).is_some()
        ),
        (None, None, true)
    );
    assert!(LimitCfg::default().validate().is_ok());
    assert!(LimitCfg { star: 0, ..cfg() }.validate().unwrap_err().contains("star"));
    assert!(LimitCfg { bse: 100, ..cfg() }.validate().is_err());
}

fn row(symbol: &str, name: &str) -> InstrumentRow {
    let board = board_of(symbol).unwrap_or(Board::SzseMain);
    let (min_qty, qty_step) = order_sizes(board);
    InstrumentRow {
        symbol: symbol.into(),
        exchange: board.exchange().as_u8(),
        board: board.as_u8(),
        name: name.into(),
        status: InstrumentStatus::Normal.as_u8(),
        flags: flags_from_name(name),
        prev_close_m: Some(1171),
        limit_up_m: Some(1288),
        limit_down_m: Some(1054),
        limit_source: LimitSource::Source.as_u8(),
        limit_pct: Some(10),
        min_qty,
        qty_step,
        list_date: Some(19910403),
        total_shares: Some(19_405_918_198),
        float_shares: Some(19_405_684_991),
        industry: Some("银行Ⅱ".into()),
    }
}

fn day(trading_day: u32, rev: u32) -> InstrumentDay {
    InstrumentDay {
        trading_day,
        status: DayStatus::Ready,
        rev,
        phase: Some(InstrumentPhase::Preopen),
        rows: 3,
        board_counts: Default::default(),
        digest: None,
        source: Some("eastmoney".into()),
        limit_computed: 3,
        mismatch: 0,
        name_outside_gb2312: 0,
        attempts: 1,
        last_error: None,
        started_us: None,
        published_us: Some(1_794_441_600_000_000),
        updated_us: 1_794_441_600_000_000,
    }
}

fn fa() -> FullAccount {
    "A0010000001".parse().unwrap()
}

#[test]
fn rows_on_the_client_wire() {
    let mut r = row("000002", "万  科Ａ");
    r.limit_up_m = None;
    r.limit_down_m = None;
    r.limit_pct = None;
    r.list_date = None;
    let item = InstrumentItem::from(&r);
    assert_eq!((item.limit_pct, item.list_date, item.min_qty), (0, 0, 100));
    let mut out = Vec::new();
    item.encode(&mut out).unwrap();
    assert_eq!(out.len(), item.wire_len());
    assert_eq!(out.len(), r.wire_len());
    assert_eq!(out.len(), ROW_FIXED_LEN + 6 + "万  科Ａ".len() + "银行Ⅱ".len());
    assert_eq!(item.industry.as_deref(), Some("银行Ⅱ"));
    assert_eq!(
        u16::from_be_bytes([out[0], out[1]]) as usize,
        out.len() - 2,
        "row_len counts what follows"
    );
    // The absent limits are i64::MIN.
    let name_end = 2 + 1 + 6 + 7 + 1 + "万  科Ａ".len();
    assert_eq!(&out[name_end + 8..name_end + 16], &NO_PRICE.to_be_bytes());
    let mut rd = Reader::new(&out);
    assert_eq!(InstrumentItem::decode(&mut rd).unwrap(), item);
    assert_eq!(rd.remaining(), 0);
    // A newer writer's extra fields are skipped by row_len.
    let mut longer = out.clone();
    longer.extend_from_slice(&[0xAA; 9]);
    let n = u16::from_be_bytes([longer[0], longer[1]]) + 9;
    longer[..2].copy_from_slice(&n.to_be_bytes());
    longer.extend_from_slice(b"next");
    let mut rd = Reader::new(&longer);
    assert_eq!(InstrumentItem::decode(&mut rd).unwrap(), item);
    assert_eq!(rd.rest(), b"next");
    // Without an industry the row ends with a zero length; a row of a writer that knows no
    // industry ends before it. Both read as none.
    let none = InstrumentItem {
        industry: None,
        ..item.clone()
    };
    let mut bare = Vec::new();
    none.encode(&mut bare).unwrap();
    assert_eq!((bare.len(), bare.last()), (none.wire_len(), Some(&0)));
    assert_eq!(InstrumentItem::decode(&mut Reader::new(&bare)).unwrap(), none);
    bare.pop();
    let n = u16::from_be_bytes([bare[0], bare[1]]) - 1;
    bare[..2].copy_from_slice(&n.to_be_bytes());
    assert_eq!(InstrumentItem::decode(&mut Reader::new(&bare)).unwrap(), none);
    // A row shorter than its fields, and a bad symbol.
    let mut short = out.clone();
    short[..2].copy_from_slice(&10u16.to_be_bytes());
    assert!(InstrumentItem::decode(&mut Reader::new(&short)).is_err());
    assert!(InstrumentItem {
        symbol: "60 05".into(),
        ..item.clone()
    }
    .encode(&mut Vec::new())
    .is_err());
    assert_eq!(
        (item.board(), item.exchange(), item.status(), item.limit_source()),
        (
            Some(Board::SzseMain),
            Some(InstrumentExchange::Szse),
            Some(InstrumentStatus::Normal),
            Some(LimitSource::Source)
        )
    );
}

#[test]
fn instrument_messages_round_trip() {
    let req = InstrumentsRequest {
        full_account: fa(),
        request_id: 7,
        market: Market::CnA,
        trading_day: 20261112,
        rev: 2,
        cursor: "000422".into(),
        limit: 800,
    };
    let frame = Upstream::InstrumentsRequest(req.clone()).to_frame().unwrap();
    assert_eq!(frame[4], 0x23);
    assert_eq!(frame.len(), 5 + 11 + 4 + 1 + 4 + 4 + 1 + 6 + 2);
    let (raw, _) = decode_frame(&frame).unwrap().unwrap();
    assert_eq!(
        Upstream::from_raw(&raw).unwrap(),
        Upstream::InstrumentsRequest(req.clone())
    );
    assert_eq!(
        (
            Upstream::InstrumentsRequest(req.clone()).client_ref(),
            Upstream::InstrumentsRequest(req.clone()).full_account()
        ),
        (7, Some(&fa()))
    );
    let q = req.to_query(99, INSTRUMENTS_MAX_PAGE_BYTES);
    assert_eq!(
        (
            q.request_id,
            q.trading_day,
            q.rev,
            q.cursor.as_str(),
            q.limit,
            q.max_bytes
        ),
        (99, 20261112, 2, "000422", 800, 49_152)
    );
    let first = InstrumentsRequest {
        trading_day: 0,
        rev: 0,
        cursor: String::new(),
        limit: 0,
        ..req.clone()
    };
    let back = Upstream::from_raw(
        &decode_frame(&Upstream::InstrumentsRequest(first.clone()).to_frame().unwrap())
            .unwrap()
            .unwrap()
            .0,
    )
    .unwrap();
    assert_eq!(back, Upstream::InstrumentsRequest(first.clone()));
    // request_id 0, a bad cursor and an unknown market are refused.
    assert!(Upstream::InstrumentsRequest(InstrumentsRequest {
        request_id: 0,
        ..first.clone()
    })
    .to_frame()
    .is_err());
    assert!(Upstream::InstrumentsRequest(InstrumentsRequest {
        cursor: "a|b".into(),
        ..first.clone()
    })
    .to_frame()
    .is_err());
    let mut payload = Upstream::InstrumentsRequest(first).encode_payload().unwrap();
    payload[15] = 9;
    assert!(matches!(
        Upstream::decode(0x23, &payload),
        Err(WireError::InvalidField { field: "market", .. })
    ));
    assert!(crate::wire::client::is_market_request(
        MsgType::InstrumentsRequest.as_u8()
    ));
    assert_eq!(
        (MsgType::from_u8(0x23), MsgType::from_u8(0xA4)),
        (Some(MsgType::InstrumentsRequest), Some(MsgType::InstrumentsResponse))
    );
    assert!(matches!(
        Downstream::decode(0x23, &[]),
        Err(WireError::UnknownType(0x23))
    ));
    assert!(matches!(Upstream::decode(0xA4, &[]), Err(WireError::UnknownType(0xA4))));

    // A page from the data service's answer.
    let query = InstrumentsQuery {
        request_id: 99,
        trading_day: 0,
        rev: 0,
        cursor: String::new(),
        limit: 2,
        max_bytes: INSTRUMENTS_MAX_PAGE_BYTES,
    };
    let rows = vec![
        row("000001", "平安银行"),
        row("000002", "万  科Ａ"),
        row("000010", "*ST美丽"),
    ];
    let page = InstrumentsPage::from_rows(
        &query,
        &PageHead::of(&day(20261112, 2), Some(&day(20261113, 0))),
        rows,
        2,
    );
    let resp = InstrumentsResponse::from_page(7, 2, &page);
    assert_eq!(
        (
            resp.result,
            resp.trading_day,
            resp.rev,
            resp.phase,
            resp.total,
            resp.latest_day,
            resp.latest_status
        ),
        (0, 20261112, 2, 1, 3, 20261113, 2)
    );
    assert_eq!(
        (
            resp.items.len(),
            resp.next_cursor.as_str(),
            resp.has_more,
            resp.px_scale,
            resp.published_us
        ),
        (2, "000002", true, 2, 1_794_441_600_000_000)
    );
    let frame = Downstream::InstrumentsResponse(resp.clone()).to_frame().unwrap();
    assert_eq!(frame[4], 0xA4);
    let back = Downstream::from_raw(&decode_frame(&frame).unwrap().unwrap().0).unwrap();
    assert_eq!(back, Downstream::InstrumentsResponse(resp.clone()));
    assert_eq!(
        (resp.instruments_result(), resp.phase(), resp.latest_status()),
        (
            Some(InstrumentsResult::Ok),
            Some(InstrumentPhase::Preopen),
            Some(DayStatus::Ready)
        )
    );
    // Undefined flag bits and unknown codes are kept or ignored, never refused.
    let mut payload = Downstream::InstrumentsResponse(resp.clone()).encode_payload().unwrap();
    let last = payload.len() - 1;
    payload[last] = 0x81;
    payload[4] = 9;
    let Downstream::InstrumentsResponse(odd) = Downstream::decode(0xA4, &payload).unwrap() else {
        panic!("not a page")
    };
    assert_eq!((odd.has_more, odd.result, odd.instruments_result()), (true, 9, None));
    let empty = InstrumentsResponse::empty(8, 2, InstrumentsResult::RateLimited, "000422");
    let back = Downstream::from_raw(
        &decode_frame(&Downstream::InstrumentsResponse(empty.clone()).to_frame().unwrap())
            .unwrap()
            .unwrap()
            .0,
    )
    .unwrap();
    assert_eq!(back, Downstream::InstrumentsResponse(empty));
    // A full page of the byte budget fits in one frame.
    let many: Vec<InstrumentRow> = (0..2_000)
        .map(|i| row(&format!("{:06}", 600_000 + i), "某某某某科技-UW"))
        .collect();
    let page = InstrumentsPage::from_rows(
        &InstrumentsQuery {
            limit: 2_000,
            ..query.clone()
        },
        &PageHead::of(&day(20261112, 2), None),
        many,
        2_000,
    );
    assert!(page.has_more && page.rows.len() < 2_000);
    let bytes: usize = page.rows.iter().map(InstrumentRow::wire_len).sum();
    assert!(bytes <= INSTRUMENTS_MAX_PAGE_BYTES as usize, "{bytes}");
    let frame = Downstream::InstrumentsResponse(InstrumentsResponse::from_page(1, 2, &page))
        .to_frame()
        .unwrap();
    assert!(frame.len() <= MAX_FRAME_LEN + 4, "{}", frame.len());
}

#[test]
fn heads_and_their_notice() {
    let head = InstrumentsHead {
        market: 2,
        trading_day: 20261112,
        rev: 2,
        phase: InstrumentPhase::Confirmed,
        rows: 5310,
        published_us: 1_794_446_400_000_000,
        limit_computed: 0,
        mismatch: 3,
    };
    assert_eq!(
        head.notice_text(),
        "instruments day=20261112 rev=2 phase=confirmed rows=5310"
    );
    let n = head.market_notice();
    assert_eq!(
        (n.market, n.kind, n.state, n.symbol.as_str(), n.until_us),
        (Some(Market::CnA), 6, 0, "", 1_794_446_400_000_000)
    );
    assert_eq!(n.notice_kind(), Some(MarketNoticeKind::InstrumentsUpdated));
    let back = Downstream::from_raw(
        &decode_frame(&Downstream::MarketNotice(n.clone()).to_frame().unwrap())
            .unwrap()
            .unwrap()
            .0,
    )
    .unwrap();
    assert_eq!(back, Downstream::MarketNotice(n.clone()));
    let parsed = InstrumentsHead::from_notice(&n).unwrap();
    assert_eq!(
        parsed,
        InstrumentsHead {
            mismatch: 0,
            ..head.clone()
        }
    );
    assert_eq!(
        InstrumentsHead::from_notice(&crate::wire::client::MarketNotice { kind: 2, ..n.clone() }),
        None
    );
    assert_eq!(
        InstrumentsHead::from_notice(&crate::wire::client::MarketNotice {
            text: "instruments day=x".into(),
            ..n.clone()
        }),
        None
    );
    let newer = crate::wire::client::MarketNotice {
        text: "instruments day=20261113 rev=1 phase=preopen rows=5300 src=file".into(),
        ..n
    };
    assert_eq!(
        InstrumentsHead::from_notice(&newer).map(|h| (h.trading_day, h.rev, h.phase)),
        Some((20261113, 1, InstrumentPhase::Preopen))
    );
}

#[test]
fn digests_follow_the_content() {
    let a = vec![row("000001", "平安银行"), row("000002", "万  科Ａ")];
    let b = vec![row("000002", "万  科Ａ"), row("000001", "平安银行")];
    let d = rows_digest(&a);
    assert!(d.starts_with(DIGEST_PREFIX) && d.len() == 71, "{d}");
    assert_eq!(d, rows_digest(&b), "order does not matter");
    let mut c = a.clone();
    c[1].limit_up_m = Some(1289);
    assert_ne!(rows_digest(&c), d);
    let mut e = a.clone();
    e[0].total_shares = Some(1);
    e[0].industry = None;
    assert_eq!(rows_digest(&e), d, "share counts and industry are not part of it");
    assert_eq!(
        rows_digest(&[]),
        format!(
            "{DIGEST_PREFIX}{}",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        )
    );
}

#[test]
fn data_queries_of_the_instrument_master() {
    let days = DataQuery::CnaInstrumentDays(InstrumentDaysQuery { request_id: 7 });
    let bytes = days.encode().unwrap();
    assert_eq!(&bytes[1..], br#"{"kind":"cna_instrument_days","request_id":7}"#);
    assert_eq!(DataQuery::decode(&bytes).unwrap(), days);
    assert_eq!(
        (days.request_id(), days.kind_name(), days.is_system()),
        (7, "cna_instrument_days", false)
    );
    let page = DataQuery::CnaInstruments(InstrumentsQuery {
        request_id: 8,
        trading_day: 0,
        rev: 0,
        cursor: String::new(),
        limit: 1000,
        max_bytes: 49_152,
    });
    let bytes = page.encode().unwrap();
    assert_eq!(&bytes[1..], br#"{"kind":"cna_instruments","request_id":8,"trading_day":0,"rev":0,"cursor":"","limit":1000,"max_bytes":49152}"#);
    assert_eq!(DataQuery::decode(&bytes).unwrap(), page);
    assert_eq!(
        (page.request_id(), page.kind_name(), page.is_system()),
        (8, "cna_instruments", false)
    );
    // Optional fields may be omitted; the rules are answered, never refused.
    let DataQuery::CnaInstruments(q) =
        DataQuery::decode(b"\x11{\"kind\":\"cna_instruments\",\"request_id\":1}").unwrap()
    else {
        panic!("not an instrument query")
    };
    assert_eq!(
        (q.trading_day, q.rev, q.cursor.as_str(), q.limit, q.max_bytes),
        (0, 0, "", 0, 0)
    );
    assert_eq!(q.check(), Ok(()));
    assert_eq!(
        InstrumentsQuery {
            cursor: "60 0519".into(),
            ..q.clone()
        }
        .check(),
        Err(InstrumentsResult::Invalid)
    );
    assert_eq!(
        InstrumentsQuery {
            trading_day: 20261131,
            ..q.clone()
        }
        .check(),
        Err(InstrumentsResult::Invalid)
    );
    assert_eq!(
        InstrumentsQuery {
            trading_day: 20261112,
            cursor: "600519".into(),
            ..q.clone()
        }
        .check(),
        Ok(())
    );
    assert_eq!(
        (
            q.effective_limit(5_000),
            InstrumentsQuery {
                limit: 3_000,
                ..q.clone()
            }
            .effective_limit(5_000),
            InstrumentsQuery {
                limit: 800,
                ..q.clone()
            }
            .effective_limit(600)
        ),
        (INSTRUMENTS_DEFAULT_LIMIT, INSTRUMENTS_MAX_LIMIT, 600)
    );
    assert_eq!(InstrumentsQuery { limit: 7, ..q.clone() }.effective_limit(0), 1);
    // The system kinds are the only ones the system store answers.
    assert!(!DataQuery::CnaBars(crate::data_query::BarsQuery {
        request_id: 1,
        market: 2,
        symbol: "600519".into(),
        period_s: 300,
        from_us: 0,
        to_us: 0,
        cursor_us: 0,
        limit: 0,
        include_forming: false
    })
    .is_system());
    for r in InstrumentsResult::ALL {
        assert_eq!(InstrumentsResult::from_u8(r.as_u8()), Some(r));
        assert_eq!(serde_json::to_value(r).unwrap(), r.as_str());
    }
    assert_eq!(InstrumentsResult::from_u8(6), None);
}

#[test]
fn days_and_pages_as_json() {
    let mut pending = day(20261113, 0);
    pending.status = DayStatus::Pending;
    pending.phase = None;
    pending.rows = 0;
    let answer = InstrumentDays::ok(7, vec![pending.clone(), day(20261112, 2), day(20261111, 2)]);
    assert_eq!(
        (answer.latest_day, answer.latest_status),
        (20261113, Some(DayStatus::Pending))
    );
    assert_eq!(answer.latest_ready().map(|d| d.trading_day), Some(20261112));
    let bytes = answer.encode().unwrap();
    assert_eq!(InstrumentDays::decode(&bytes).unwrap(), answer);
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.starts_with(r#"{"request_id":7,"result":"ok","latest_day":20261113,"latest_status":"pending","days":[{"trading_day":20261113,"status":"pending","rev":0,"phase":null,"rows":0,"#), "{text}");
    let none = InstrumentDays::empty(8, InstrumentsResult::Unavailable, "instrument store not configured");
    assert_eq!(
        String::from_utf8(none.encode().unwrap()).unwrap(),
        r#"{"request_id":8,"result":"unavailable","latest_day":0,"latest_status":null,"days":[],"detail":"instrument store not configured"}"#
    );
    assert_eq!(
        InstrumentDays::decode(br#"{"request_id":9,"result":"ok"}"#)
            .unwrap()
            .days
            .len(),
        0
    );
    assert_eq!(InstrumentDays::decode(b"").unwrap_err(), DataQueryError::Empty);
    // Pages: rows in code order, at most the limit, the cursor after the last row.
    let q = InstrumentsQuery {
        request_id: 3,
        trading_day: 0,
        rev: 0,
        cursor: String::new(),
        limit: 2,
        max_bytes: 0,
    };
    let head = PageHead::of(&day(20261112, 2), None);
    assert_eq!(
        (head.latest_day, head.latest_status),
        (20261112, Some(DayStatus::Ready))
    );
    let p = InstrumentsPage::from_rows(
        &q,
        &head,
        vec![
            row("000001", "平安银行"),
            row("000002", "万  科Ａ"),
            row("000010", "*ST美丽"),
        ],
        2,
    );
    assert_eq!(
        (p.rows.len(), p.has_more, p.next_cursor.as_str(), p.total, p.rev),
        (2, true, "000002", 3, 2)
    );
    let last = InstrumentsPage::from_rows(
        &InstrumentsQuery {
            cursor: "000002".into(),
            ..q.clone()
        },
        &head,
        vec![row("000010", "*ST美丽")],
        2,
    );
    assert_eq!(
        (last.rows.len(), last.has_more, last.next_cursor.as_str()),
        (1, false, "000010")
    );
    let none = InstrumentsPage::from_rows(
        &InstrumentsQuery {
            cursor: "000010".into(),
            ..q.clone()
        },
        &head,
        vec![],
        2,
    );
    assert_eq!(
        (none.rows.len(), none.has_more, none.next_cursor.as_str(), none.result),
        (0, false, "000010", InstrumentsResult::Ok)
    );
    // The byte budget keeps at least one row.
    let tight = InstrumentsPage::from_rows(
        &InstrumentsQuery {
            max_bytes: 10,
            ..q.clone()
        },
        &head,
        vec![row("000001", "平安银行"), row("000002", "万  科Ａ")],
        2,
    );
    assert_eq!((tight.rows.len(), tight.has_more), (1, true));
    let bytes = p.encode().unwrap();
    assert_eq!(InstrumentsPage::decode(&bytes).unwrap(), p);
    let unordered = InstrumentsPage {
        rows: vec![row("000002", "万  科Ａ"), row("000001", "平安银行")],
        ..p.clone()
    };
    assert!(matches!(
        InstrumentsPage::decode(&unordered.encode().unwrap()),
        Err(DataQueryError::Invalid(_))
    ));
    let changed = InstrumentsPage::empty(
        4,
        InstrumentsResult::Changed,
        Some(&head),
        "000422",
        "revision 1 is replaced by 2",
    );
    let text = String::from_utf8(changed.encode().unwrap()).unwrap();
    assert!(text.starts_with(r#"{"request_id":4,"result":"changed","trading_day":20261112,"rev":2,"phase":"preopen","total":3,"px_scale":2,"#), "{text}");
    assert_eq!(InstrumentsPage::decode(text.as_bytes()).unwrap(), changed);
    // A row of the documented JSON.
    let r: InstrumentRow = serde_json::from_str(
        r#"{"symbol":"000001","exchange":2,"board":3,"name":"平安银行","status":1,"flags":0,"prev_close_m":1171,"limit_up_m":1288,"limit_down_m":1054,"limit_source":2,"limit_pct":10,"min_qty":100,"qty_step":100,"list_date":19910403,"total_shares":19405918198,"float_shares":19405684991,"industry":"银行Ⅱ"}"#
    ).unwrap();
    assert_eq!(r, row("000001", "平安银行"));
    assert_eq!(
        (r.board(), r.exchange(), r.status(), r.limit_source()),
        (
            Some(Board::SzseMain),
            Some(InstrumentExchange::Szse),
            Some(InstrumentStatus::Normal),
            Some(LimitSource::Source)
        )
    );
    let minimal: InstrumentRow = serde_json::from_str(r#"{"symbol":"688827","exchange":1,"board":2,"name":"C钶锐","status":1,"limit_source":1,"min_qty":200,"qty_step":1}"#).unwrap();
    assert_eq!(
        (minimal.flags, minimal.limit_up_m, minimal.list_date),
        (Flags::NONE, None, None)
    );
}
