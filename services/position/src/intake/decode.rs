//! Ver=11 frame → [`Report`]: what one execution report means for positions.
//!
//! ```text
//! [Ver=11 frame] ─ ver11_protocol::parse_full ─► (reply_seq, header account, FIX)
//!   ─ dialect::decode_report ─► ExecReport | CancelReject, with the (49,56,34) dedup key
//!   ─ report_trading_day ─► trading day of the dedup key (ExecID date; Tag 60 for 35=9)
//!   35=8 150=F ─► FillReport: ExecID → (market, trading day, sequence), Tag 32/31 → qty/price,
//!                 trade currency from the symbol
//!   other 35=8 ─► OrderEvent (status, order quantity, cumulative quantity)
//!   35=9       ─► no position effect
//! ```
//!
//! - The account is the one in the Ver=11 header; a different FIX 57 + 1 is reported in
//!   [`Report::fix_account`] (the engine logs it) and otherwise ignored. A message read back from
//!   reply's FIX log ([`decode_fix`]) has no header: its account is its own 57 + 1 and its
//!   reply_seq is 0.
//! - Quantities must satisfy FIX 4.4 ([`dialect::check_quantities`]); a fill needs Tag 32 > 0,
//!   Tag 31, and a well-formed ExecID of the report's market.
//! - Fee and tax are not decoded here: [`to_fill`] asks the [`ChargeModel`] once the fill is about
//!   to be applied.
//!
//! Decoding is pure (no state, no I/O), so it runs in the intake task before the engine sees the
//! report.

use std::collections::BTreeMap;
use std::sync::Arc;

use bytes::Bytes;
use chrono::Datelike;
use kunlun_common::account_id::FullAccount;
use kunlun_common::engine::parse_exec_id;
use kunlun_common::fix_protocol::dedup::report_trading_day;
use kunlun_common::fix_protocol::dialect::{self, DecodedReport, ValidatedReport};
use kunlun_common::market::{Market, MarketParams, Price};
use kunlun_common::order_types::{ExecType, Side};
use kunlun_common::position::{Amount, Ccy, OrderKey, PositionKey, Qty, SymbolKey, TradeClass};
use kunlun_common::ver11_protocol;

use crate::engine::charges::ChargeModel;
use crate::engine::{Fill, FillSource, OrderEvent};

/// What decoding needs besides the frame.
#[derive(Clone, Debug, Default)]
pub struct DecodeCtx {
    /// Market parameters (trading-day rule of 35=9 reports).
    pub markets: BTreeMap<Market, MarketParams>,
    /// Trade currency per symbol, where the default does not apply.
    pub ccy_overrides: BTreeMap<String, Ccy>,
}

impl DecodeCtx {
    /// Trade currency of a symbol: the override, else CNY for A-shares and the quote currency
    /// for FX.
    pub fn ccy_for(&self, market: Market, symbol: &str) -> Option<Ccy> {
        self.ccy_overrides
            .get(symbol)
            .copied()
            .or_else(|| Ccy::for_symbol(market, symbol))
    }

    fn params(&self, market: Market) -> MarketParams {
        self.markets
            .get(&market)
            .cloned()
            .unwrap_or_else(|| MarketParams::default_for(market))
    }
}

/// A fill (150=F) before its charges are decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FillReport {
    /// ExecID.
    pub exec_id: Arc<str>,
    /// Sequence within the market and trading day.
    pub exec_seq: u64,
    /// Trading day (YYYYMMDD) from the ExecID.
    pub trading_day: u32,
    /// Order ID.
    pub order_id: u64,
    /// Position track.
    pub key: PositionKey,
    /// Trade currency.
    pub ccy: Ccy,
    /// Side.
    pub side: Side,
    /// Quantity (Tag 32).
    pub qty: Qty,
    /// Price (Tag 31).
    pub px: Price,
    /// Transaction time (Tag 60).
    pub transact_time_us: i64,
    /// Cumulative filled quantity (Tag 14).
    pub cum_qty: u64,
    /// Order quantity (Tag 38).
    pub order_qty: u64,
}

impl FillReport {
    /// Key of the filling order.
    pub const fn order_key(&self) -> OrderKey {
        OrderKey {
            trading_day: self.trading_day,
            order_id: self.order_id,
        }
    }
}

/// Position meaning of a report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReportMsg {
    /// A fill.
    Fill(FillReport),
    /// An order status change without a fill.
    Order(OrderEvent),
    /// No position effect (35=9).
    None,
}

/// One decoded report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// reply_seq of the frame.
    pub reply_seq: u64,
    /// Account of the Ver=11 header.
    pub account: FullAccount,
    /// Account of FIX 57 + 1.
    pub fix_account: FullAccount,
    /// Trading day of the dedup key.
    pub day: u32,
    /// (49,56,34) dedup key.
    pub dedup_key: u64,
    /// Tag 43 = Y.
    pub poss_dup: bool,
    /// Position meaning.
    pub msg: ReportMsg,
    /// Where the report came from.
    pub source: FillSource,
    /// The frame, kept for dead-letter records.
    pub frame: Bytes,
}

/// Why a frame could not be decoded; `reason` is the dead-letter reason code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodeError {
    /// Dead-letter reason code.
    pub reason: &'static str,
    /// Explanation.
    pub detail: String,
    /// reply_seq, when the frame header was readable.
    pub reply_seq: Option<u64>,
}

impl DecodeError {
    fn new(reason: &'static str, detail: impl Into<String>, reply_seq: Option<u64>) -> Self {
        Self {
            reason,
            detail: detail.into(),
            reply_seq,
        }
    }
}

/// `YYYYMMDD` key of a date.
pub fn date_key(d: chrono::NaiveDate) -> u32 {
    (d.year() as u32) * 10_000 + d.month() * 100 + d.day()
}

/// FIX text of a Ver=11 frame for dead-letter records (the whole frame when it is unreadable).
pub fn frame_text(frame: &[u8]) -> String {
    let fix = ver11_protocol::parse_full(frame).map(|(_, _, f)| f).unwrap_or(frame);
    String::from_utf8_lossy(fix).into_owned()
}

/// Decode one Ver=11 frame (the payload after its kind byte).
pub fn decode(frame: Bytes, ctx: &DecodeCtx, source: FillSource) -> Result<Report, DecodeError> {
    let (reply_seq, account, fix) =
        ver11_protocol::parse_full(&frame).map_err(|e| DecodeError::new("bad_frame", e.to_string(), None))?;
    let seq = Some(reply_seq);
    let (v, decoded) = dialect::decode_report(fix)
        .map_err(|e| DecodeError::new("invalid_fix", format!("{e} ({})", e.reason_code()), seq))?;
    let parsed = Parsed {
        reply_seq,
        seq,
        account,
        frame: frame.clone(),
    };
    report_of(parsed, v, decoded, ctx, source)
}

/// Decode one FIX message read back from reply's FIX log: its account is its own 57 + 1, its
/// reply_seq 0, and the frame kept for dead-letter records is a Ver=11 frame around it.
pub fn decode_fix(fix: &[u8], ctx: &DecodeCtx, source: FillSource) -> Result<Report, DecodeError> {
    let (v, decoded) = dialect::decode_report(fix)
        .map_err(|e| DecodeError::new("invalid_fix", format!("{e} ({})", e.reason_code()), None))?;
    let account = v.full_account;
    let frame = Bytes::from(ver11_protocol::build_for(0, &account, fix));
    report_of(
        Parsed {
            reply_seq: 0,
            seq: None,
            account,
            frame,
        },
        v,
        decoded,
        ctx,
        source,
    )
}

/// What the envelope of a report gave.
struct Parsed {
    reply_seq: u64,
    seq: Option<u64>,
    account: FullAccount,
    frame: Bytes,
}

fn report_of(
    p: Parsed,
    v: ValidatedReport,
    decoded: DecodedReport,
    ctx: &DecodeCtx,
    source: FillSource,
) -> Result<Report, DecodeError> {
    let Parsed {
        reply_seq,
        seq,
        account,
        frame,
    } = p;
    let day = report_trading_day(&v, &decoded, |m| ctx.params(m));
    let msg = match decoded {
        DecodedReport::CancelReject(_) => ReportMsg::None,
        DecodedReport::Exec(er) => {
            dialect::check_quantities(&er).map_err(|e| DecodeError::new("qty_inconsistent", e.to_string(), seq))?;
            let sym = SymbolKey::new(er.market, &er.symbol);
            let pos = PositionKey::new(account, sym, TradeClass::Cash);
            match er.exec_type {
                ExecType::Trade => {
                    let bad =
                        |detail: String| DecodeError::new("bad_fill", format!("ExecID {}: {detail}", er.exec_id), seq);
                    if er.last_qty == 0 {
                        return Err(bad("150=F without Tag 32".into()));
                    }
                    let qty =
                        Qty::try_from(er.last_qty).map_err(|_| bad(format!("Tag 32 {} out of range", er.last_qty)))?;
                    let px = er.last_px.ok_or_else(|| bad("150=F without Tag 31".into()))?;
                    let (market, date, exec_seq) =
                        parse_exec_id(&er.exec_id).ok_or_else(|| bad("malformed ExecID".into()))?;
                    if market != er.market {
                        return Err(bad(format!(
                            "ExecID market {market} differs from the report market {}",
                            er.market
                        )));
                    }
                    let ccy = ctx
                        .ccy_for(er.market, &er.symbol)
                        .ok_or_else(|| bad(format!("no trade currency for {} {}", er.market, er.symbol)))?;
                    ReportMsg::Fill(FillReport {
                        exec_id: Arc::from(er.exec_id.as_str()),
                        exec_seq,
                        trading_day: date_key(date),
                        order_id: er.order_id,
                        key: pos,
                        ccy,
                        side: er.side,
                        qty,
                        px,
                        transact_time_us: er.transact_time_us,
                        cum_qty: er.cum_qty,
                        order_qty: er.order_qty,
                    })
                }
                ExecType::TradeCancel => {
                    return Err(DecodeError::new(
                        "unsupported_exec_type",
                        format!("ExecID {}: 150=H is not supported", er.exec_id),
                        seq,
                    ));
                }
                _ => ReportMsg::Order(OrderEvent {
                    key: OrderKey::new(day, er.order_id),
                    pos,
                    side: er.side,
                    status: er.ord_status,
                    order_qty: er.order_qty,
                    cum_qty: er.cum_qty,
                    px: er.price,
                }),
            }
        }
    };
    Ok(Report {
        reply_seq,
        account,
        fix_account: v.full_account,
        day,
        dedup_key: v.dedup_key,
        poss_dup: v.poss_dup,
        msg,
        source,
        frame,
    })
}

/// The engine's fill of `f`, with fee and tax decided by `model`.
///
/// A price the engine cannot hold exactly (more than `AMOUNT_SCALE` decimals) yields a zero
/// notional, which the ledger then refuses.
pub fn to_fill(f: &FillReport, model: &dyn ChargeModel, source: FillSource) -> Fill {
    let mut fill = Fill {
        exec_id: f.exec_id.clone(),
        exec_seq: f.exec_seq,
        trading_day: f.trading_day,
        order_id: f.order_id,
        key: f.key.clone(),
        ccy: f.ccy,
        side: f.side,
        qty: f.qty,
        px: f.px,
        amount: Amount::of(&f.px, f.qty).unwrap_or(Amount::ZERO),
        ch: Default::default(),
        ch_source: Default::default(),
        transact_time_us: f.transact_time_us,
        cum_qty: f.cum_qty,
        order_qty: f.order_qty,
        source,
    };
    let (ch, src) = model.charges(&fill.charge_ctx());
    fill.ch = ch;
    fill.ch_source = src;
    fill
}

#[cfg(test)]
pub(crate) mod tests {
    use kunlun_common::engine::{cxl_rej_reason, CancelReject, CxlRejResponseTo, EngineOutput, ExecReport};
    use kunlun_common::fix_protocol::dialect::Header;
    use kunlun_common::order_types::{OrdStatus, OrdType, TimeInForce};
    use kunlun_common::position::{ChargeSource, Charges};

    use super::*;
    use crate::engine::charges::ConfigCharges;

    pub(crate) fn fa(s: &str) -> FullAccount {
        s.parse().unwrap()
    }

    /// An execution report of `account` with sensible defaults.
    pub(crate) fn exec(account: &str, exec_id: &str, order_id: u64, symbol: &str, side: Side) -> ExecReport {
        let market = if symbol.chars().all(|c| c.is_ascii_digit()) {
            Market::CnA
        } else {
            Market::Fx
        };
        ExecReport {
            exec_id: exec_id.into(),
            order_id,
            full_account: fa(account),
            client_order_id: format!("C{order_id}"),
            orig_client_order_id: None,
            market,
            exchange: if market == Market::CnA {
                kunlun_common::market::Exchange::from_symbol(symbol)
            } else {
                None
            },
            symbol: symbol.into(),
            side,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            exec_type: ExecType::New,
            ord_status: OrdStatus::New,
            order_qty: 0,
            price: None,
            last_qty: 0,
            last_px: None,
            cum_qty: 0,
            leaves_qty: 0,
            avg_px: None,
            text: None,
            ord_rej_reason: None,
            transact_time_us: 1_793_334_000_000_000,
        }
    }

    /// A fill report: `qty` at `px` completing an order of `qty`.
    pub(crate) fn trade(
        account: &str,
        exec_id: &str,
        order_id: u64,
        symbol: &str,
        side: Side,
        qty: u64,
        px: &str,
    ) -> ExecReport {
        let px: Price = px.parse().unwrap();
        ExecReport {
            exec_type: ExecType::Trade,
            ord_status: OrdStatus::Filled,
            order_qty: qty,
            price: Some(px),
            last_qty: qty,
            last_px: Some(px),
            cum_qty: qty,
            leaves_qty: 0,
            avg_px: Some(px),
            ..exec(account, exec_id, order_id, symbol, side)
        }
    }

    /// Ver=11 frame of `out` with header account `header`, FIX MsgSeqNum `msg_seq`.
    pub(crate) fn frame(out: &EngineOutput, header: &str, reply_seq: u64, msg_seq: u64) -> Bytes {
        let market = match out {
            EngineOutput::Exec(e) => e.market,
            EngineOutput::CancelReject(c) => c.market,
        };
        let h = Header::for_market(market, "KUNLUN-ORD", msg_seq, false, 1_793_334_000_000_000);
        let fix = dialect::encode_output(out, &h);
        Bytes::from(ver11_protocol::build_for(reply_seq, &fa(header), &fix))
    }

    fn ctx() -> DecodeCtx {
        DecodeCtx::default()
    }

    #[test]
    fn fill_report_is_decoded_and_charged() {
        let er = trade(
            "A0010000001",
            "A202610300000000125",
            9003,
            "600519",
            Side::Sell,
            1000,
            "110.00",
        );
        let r = decode(
            frame(&EngineOutput::Exec(er), "A0010000001", 77, 5),
            &ctx(),
            FillSource::Live,
        )
        .unwrap();
        assert_eq!(
            (r.reply_seq, r.day, r.account, r.fix_account),
            (77, 20261030, fa("A0010000001"), fa("A0010000001"))
        );
        let ReportMsg::Fill(f) = &r.msg else {
            panic!("{:?}", r.msg)
        };
        assert_eq!(
            (f.exec_seq, f.trading_day, f.order_id, f.qty),
            (125, 20261030, 9003, 1000)
        );
        assert_eq!(f.key.sym, SymbolKey::new(Market::CnA, "600519"));
        assert_eq!(f.ccy, Ccy::CNY);
        let fill = to_fill(f, &ConfigCharges::default(), FillSource::Live);
        assert_eq!(fill.amount, Amount::from_units(110_000));
        assert_eq!(
            (fill.ch, fill.ch_source),
            (
                Charges::new(Amount::from_units(110), Amount::ZERO),
                ChargeSource::Config
            )
        );
        assert_eq!(frame_text(&r.frame).split('\u{1}').next(), Some("8=FIX.4.4"));
    }

    #[test]
    fn header_account_wins_over_fix_account() {
        let er = trade(
            "A0010000001",
            "F202610300000000001",
            1,
            "EURUSD",
            Side::Buy,
            100_000,
            "1.08345",
        );
        let r = decode(
            frame(&EngineOutput::Exec(er), "B0020000002", 1, 1),
            &ctx(),
            FillSource::Live,
        )
        .unwrap();
        assert_eq!((r.account, r.fix_account), (fa("B0020000002"), fa("A0010000001")));
        let ReportMsg::Fill(f) = &r.msg else { panic!() };
        assert_eq!(f.key.account, fa("B0020000002"));
        assert_eq!(f.ccy, Ccy::USD);
    }

    #[test]
    fn non_fill_reports_become_order_events_or_nothing() {
        let mut er = exec("A0010000001", "A202610300000000001", 9, "600519", Side::Buy);
        er.order_qty = 300;
        er.leaves_qty = 300;
        er.price = Some("10.00".parse().unwrap());
        let r = decode(
            frame(&EngineOutput::Exec(er), "A0010000001", 1, 1),
            &ctx(),
            FillSource::Live,
        )
        .unwrap();
        let ReportMsg::Order(ev) = &r.msg else {
            panic!("{:?}", r.msg)
        };
        assert_eq!(
            (ev.key, ev.status, ev.order_qty, ev.cum_qty),
            (OrderKey::new(20261030, 9), OrdStatus::New, 300, 0)
        );
        let cr = CancelReject {
            order_id: 9,
            full_account: fa("A0010000001"),
            client_order_id: "x".into(),
            orig_client_order_id: "C9".into(),
            market: Market::CnA,
            ord_status: OrdStatus::New,
            response_to: CxlRejResponseTo::Cancel,
            reason: cxl_rej_reason::TOO_LATE,
            text: "too late".into(),
            transact_time_us: 1_793_334_000_000_000,
        };
        let r = decode(
            frame(&EngineOutput::CancelReject(cr), "A0010000001", 2, 2),
            &ctx(),
            FillSource::Live,
        )
        .unwrap();
        assert_eq!(r.msg, ReportMsg::None);
        assert_eq!(r.day, 20261030);
    }

    #[test]
    fn bad_frames_and_fills_have_reasons() {
        let err = decode(Bytes::from_static(b"garbage"), &ctx(), FillSource::Live).unwrap_err();
        assert_eq!(err.reason, "bad_frame");
        let bad_fix = Bytes::from(ver11_protocol::build_for(
            3,
            &fa("A0010000001"),
            b"8=FIX.4.2\x019=5\x0135=8\x0110=000\x01",
        ));
        let err = decode(bad_fix, &ctx(), FillSource::Live).unwrap_err();
        assert_eq!((err.reason, err.reply_seq), ("invalid_fix", Some(3)));
        let mut er = trade(
            "A0010000001",
            "A202610300000000001",
            1,
            "600519",
            Side::Buy,
            100,
            "10.00",
        );
        er.leaves_qty = 5;
        er.ord_status = OrdStatus::PartiallyFilled;
        let err = decode(
            frame(&EngineOutput::Exec(er), "A0010000001", 4, 4),
            &ctx(),
            FillSource::Live,
        )
        .unwrap_err();
        assert_eq!(err.reason, "qty_inconsistent");
        let er = trade(
            "A0010000001",
            "F202610300000000001",
            1,
            "600519",
            Side::Buy,
            100,
            "10.00",
        );
        let err = decode(
            frame(&EngineOutput::Exec(er), "A0010000001", 5, 5),
            &ctx(),
            FillSource::Live,
        )
        .unwrap_err();
        assert_eq!(err.reason, "bad_fill");
        assert!(err.detail.contains("market"), "{}", err.detail);
        let er = trade("A0010000001", "A2026", 1, "600519", Side::Buy, 100, "10.00");
        let err = decode(
            frame(&EngineOutput::Exec(er), "A0010000001", 6, 6),
            &ctx(),
            FillSource::Live,
        )
        .unwrap_err();
        assert!(err.detail.contains("malformed"), "{}", err.detail);
    }

    #[test]
    fn fix_log_messages_take_their_own_account() {
        let er = trade(
            "A0010000001",
            "A202610300000000125",
            9003,
            "600519",
            Side::Sell,
            1000,
            "110.00",
        );
        let f = frame(&EngineOutput::Exec(er), "B0020000002", 77, 5);
        let (_, _, fix) = ver11_protocol::parse_full(&f).unwrap();
        let r = decode_fix(fix, &ctx(), FillSource::FixLog).unwrap();
        assert_eq!(
            (r.reply_seq, r.account, r.fix_account, r.source),
            (0, fa("A0010000001"), fa("A0010000001"), FillSource::FixLog)
        );
        let live = decode(f.clone(), &ctx(), FillSource::Live).unwrap();
        assert_eq!(
            (r.day, r.dedup_key),
            (live.day, live.dedup_key),
            "the same dedup key as the live copy"
        );
        let ReportMsg::Fill(fill) = &r.msg else {
            panic!("{:?}", r.msg)
        };
        assert_eq!(fill.key.account, fa("A0010000001"));
        assert_eq!(frame_text(&r.frame).as_bytes(), fix);
        let err = decode_fix(b"8=FIX.4.4\x019=5\x0135=8\x0110=000\x01", &ctx(), FillSource::FixLog).unwrap_err();
        assert_eq!((err.reason, err.reply_seq), ("invalid_fix", None));
    }

    #[test]
    fn currency_overrides_apply() {
        let mut c = ctx();
        assert_eq!(c.ccy_for(Market::Fx, "XAU"), None);
        c.ccy_overrides.insert("XAU".into(), Ccy::USD);
        assert_eq!(c.ccy_for(Market::Fx, "XAU"), Some(Ccy::USD));
        assert_eq!(c.ccy_for(Market::Fx, "USDJPY"), Some(Ccy::JPY));
    }
}
