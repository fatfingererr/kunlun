//! Report frames and engine set-up shared by the integration tests.

#![allow(dead_code)]

pub mod dev_a4;

use std::sync::{Arc, Mutex};

use bytes::Bytes;
use chrono::{DateTime, Utc};
use kunlun_common::account_id::FullAccount;
use kunlun_common::engine::{EngineOutput, ExecReport};
use kunlun_common::fix_protocol::dialect::{self, Header};
use kunlun_common::market::{Exchange, Market, Price};
use kunlun_common::order_types::{ExecType, OrdStatus, OrdType, Side, TimeInForce};
use kunlun_common::ver11_protocol;
use kunlun_common::PayloadKind;
use kunlun_position::engine::actor::Clock;
use kunlun_position::export::cursor::FillReader;
use kunlun_position::store::wal::WalRecord;
use kunlun_position::store::{self, wal};

/// A clock the test moves by hand.
#[derive(Clone)]
pub struct TestClock(pub Arc<Mutex<DateTime<Utc>>>);

impl TestClock {
    /// Clock at `rfc3339`.
    pub fn at(rfc3339: &str) -> Self {
        Self(Arc::new(Mutex::new(
            DateTime::parse_from_rfc3339(rfc3339).unwrap().with_timezone(&Utc),
        )))
    }

    /// Move to `rfc3339`.
    pub fn set(&self, rfc3339: &str) {
        *self.0.lock().unwrap() = DateTime::parse_from_rfc3339(rfc3339).unwrap().with_timezone(&Utc);
    }

    /// The engine's view of this clock.
    pub fn clock(&self) -> Clock {
        let c = self.0.clone();
        Arc::new(move || *c.lock().unwrap())
    }
}

/// 2026-10-30 11:00 Shanghai, 2026-10-29 23:00 New York: trading day 20261030 for both markets.
pub const T0: &str = "2026-10-30T03:00:00Z";

pub fn fa(s: &str) -> FullAccount {
    s.parse().unwrap()
}

fn market_of(symbol: &str) -> Market {
    if symbol.chars().all(|c| c.is_ascii_digit()) {
        Market::CnA
    } else {
        Market::Fx
    }
}

/// Builder of the reports of one order.
#[derive(Clone)]
pub struct Order {
    pub account: String,
    pub order_id: u64,
    pub symbol: String,
    pub side: Side,
    pub qty: u64,
    pub day: u32,
}

impl Order {
    pub fn new(account: &str, order_id: u64, symbol: &str, side: Side, qty: u64, day: u32) -> Self {
        Self {
            account: account.into(),
            order_id,
            symbol: symbol.into(),
            side,
            qty,
            day,
        }
    }

    fn base(&self, exec_seq: u64) -> ExecReport {
        let market = market_of(&self.symbol);
        let prefix = if market == Market::Fx { 'F' } else { 'A' };
        ExecReport {
            exec_id: format!("{prefix}{}{exec_seq:010}", self.day),
            order_id: self.order_id,
            full_account: fa(&self.account),
            client_order_id: format!("C{}", self.order_id),
            orig_client_order_id: None,
            market,
            exchange: if market == Market::CnA {
                Exchange::from_symbol(&self.symbol)
            } else {
                None
            },
            symbol: self.symbol.clone(),
            side: self.side,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            exec_type: ExecType::New,
            ord_status: OrdStatus::New,
            order_qty: self.qty,
            price: None,
            last_qty: 0,
            last_px: None,
            cum_qty: 0,
            leaves_qty: self.qty,
            avg_px: None,
            text: None,
            ord_rej_reason: None,
            transact_time_us: 1_793_334_000_000_000,
        }
    }

    /// 150=0.
    pub fn new_ack(&self, exec_seq: u64) -> EngineOutput {
        EngineOutput::Exec(self.base(exec_seq))
    }

    /// 150=F of `qty` at `px`, cumulative `cum`.
    pub fn fill(&self, exec_seq: u64, qty: u64, px: &str, cum: u64) -> EngineOutput {
        let px: Price = px.parse().unwrap();
        let filled = cum == self.qty;
        EngineOutput::Exec(ExecReport {
            exec_type: ExecType::Trade,
            ord_status: if filled {
                OrdStatus::Filled
            } else {
                OrdStatus::PartiallyFilled
            },
            price: Some(px),
            last_qty: qty,
            last_px: Some(px),
            cum_qty: cum,
            leaves_qty: self.qty - cum,
            avg_px: Some(px),
            ..self.base(exec_seq)
        })
    }

    /// 150=4 after `cum` was filled.
    pub fn cancel(&self, exec_seq: u64, cum: u64) -> EngineOutput {
        EngineOutput::Exec(ExecReport {
            exec_type: ExecType::Canceled,
            ord_status: OrdStatus::Canceled,
            cum_qty: cum,
            leaves_qty: 0,
            orig_client_order_id: Some(format!("C{}", self.order_id)),
            ..self.base(exec_seq)
        })
    }
}

/// `out` with transaction time `ts_us`.
pub fn timed(mut out: EngineOutput, ts_us: i64) -> EngineOutput {
    match &mut out {
        EngineOutput::Exec(e) => e.transact_time_us = ts_us,
        EngineOutput::CancelReject(c) => c.transact_time_us = ts_us,
    }
    out
}

/// FIX message of `out`, MsgSeqNum `msg_seq`.
pub fn fix_bytes(out: &EngineOutput, msg_seq: u64, poss_dup: bool) -> Vec<u8> {
    let market = match out {
        EngineOutput::Exec(e) => e.market,
        EngineOutput::CancelReject(c) => c.market,
    };
    let h = Header::for_market(market, "KUNLUN-ORD", msg_seq, poss_dup, 1_793_334_000_000_000);
    dialect::encode_output(out, &h)
}

/// The line reply writes to its FIX log for `out` received at `received_us`.
pub fn log_line(out: &EngineOutput, msg_seq: u64, received_us: i64) -> String {
    kunlun_common::fix_protocol::pretty::format_fix_log_line(received_us as u64, &fix_bytes(out, msg_seq, false))
}

/// Ver=11 frame (without the kind byte) of `out` for `account`, FIX MsgSeqNum `msg_seq`.
pub fn frame(out: &EngineOutput, reply_seq: u64, msg_seq: u64, poss_dup: bool) -> Bytes {
    let account = match out {
        EngineOutput::Exec(e) => e.full_account,
        EngineOutput::CancelReject(c) => c.full_account,
    };
    Bytes::from(ver11_protocol::build_for(
        reply_seq,
        &account,
        &fix_bytes(out, msg_seq, poss_dup),
    ))
}

/// K14 payload `[0x06][frame]`.
pub fn payload(out: &EngineOutput, reply_seq: u64, msg_seq: u64, poss_dup: bool) -> Bytes {
    Bytes::from(PayloadKind::Ver11Reply.prepend(&frame(out, reply_seq, msg_seq, poss_dup)))
}

/// Example 1 and example 4 of the design: three accounts trading 600519 on 20261030.
/// Returns the reports in sending order.
pub fn example_4_reports() -> Vec<EngineOutput> {
    let d = 20261030;
    let o1 = Order::new("A0010000001", 9001, "600519", Side::Buy, 2000, d);
    let o2 = Order::new("A0010000001", 9002, "600519", Side::Buy, 1000, d);
    let o3 = Order::new("A0010000001", 9003, "600519", Side::Sell, 1000, d);
    let o7 = Order::new("A0010000002", 9007, "600519", Side::Buy, 1000, d);
    let o8 = Order::new("B0020000003", 9008, "600519", Side::Sell, 500, d);
    vec![
        o1.new_ack(1),
        o1.fill(2, 2000, "100.00", 2000),
        o2.new_ack(3),
        o2.fill(4, 1000, "106.00", 1000),
        o3.new_ack(5),
        o3.fill(6, 1000, "110.00", 1000),
        o7.new_ack(7),
        o7.fill(8, 1000, "107.00", 1000),
        o8.new_ack(9),
        o8.fill(10, 500, "109.00", 500),
    ]
}

/// Final FIFO matches of one (account, symbol, trading day): the newest revision exported and
/// its matches.
pub type ExportedMatches = std::collections::BTreeMap<(String, String, u32), (u32, std::collections::BTreeSet<String>)>;

/// Every match exported from the WALs of `data_dir` (fill and recalculation records), reduced as
/// a reader of the database does: per (account, symbol, trading day), the matches of the newest
/// revision stored.
pub fn exported_matches(data_dir: &std::path::Path) -> ExportedMatches {
    let mut reader = FillReader::new(data_dir, FillReader::start_of(data_dir, None, 0));
    let mut out = ExportedMatches::new();
    while let Some(chunk) = reader.next_chunk(10_000, 1 << 24).unwrap() {
        for m in chunk.matches {
            let e = out
                .entry((m.full_account.clone(), m.symbol.clone(), m.trading_day))
                .or_insert((m.rev, Default::default()));
            if m.rev > e.0 {
                *e = (m.rev, Default::default());
            }
            if m.rev == e.0 {
                e.1.insert(format!(
                    "{}<{}|{}|{}|{}",
                    m.close_exec_id, m.open_exec_id, m.qty, m.cost, m.realized
                ));
            }
        }
    }
    out
}

/// The match sets of [`exported_matches`] without their revisions.
pub fn match_sets(m: &ExportedMatches) -> Vec<((String, String, u32), std::collections::BTreeSet<String>)> {
    m.iter().map(|(k, v)| (k.clone(), v.1.clone())).collect()
}

/// Every record of every WAL under `data_dir`, in order.
pub fn wal_records(data_dir: &std::path::Path) -> Vec<WalRecord> {
    store::day_dirs(data_dir)
        .into_iter()
        .flat_map(|d| {
            wal::read_file(&store::day_dir(data_dir, d), d)
                .unwrap()
                .records
                .into_iter()
                .map(|(_, r)| r)
        })
        .collect()
}
