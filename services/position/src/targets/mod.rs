//! Trading targets of the clients: per account and symbol, one target (a side and a traded
//! amount) for one trading day, the target day.
//!
//! ```text
//! client 0x14 TargetSet ─► dispatch ─K15 [0x19][u64 session_id][TargetSet] (K14 listener)─►
//!   intake worker ─► TargetServer (own task) ─► engine control lane (ControlMsg::Target)
//!   ─► Engine::apply_target: [targets] enabled ─► target day ─► TargetBook::decide
//!        ─► WAL TargetRec 0x0C, synced ─► TargetBook::apply
//!   ─► one QueryResponse (body kind 6, one TargetSnapshot) as reply bytes ─► dispatch ─► client
//! client 0x13 Query kind 8 ─► dispatch ─K15 [0x12]─► one TargetSnapshot per symbol the account
//!   holds (any trade class, flat ones included) or has an active target for
//! ```
//!
//! Every key (account × market × symbol) has a version `rev`, raised by every set, clear and
//! expiry and never reset. A client sends the version it saw (`base_rev`: the active target's
//! `rev`, otherwise the row's `rev`, 0 for a symbol without a row); the rules, in order:
//!
//! | # | Situation | Outcome |
//! |---|---|---|
//! | 1 | the key's last event has the current `rev` and the request's `base_rev`, action, side, amount and note | replay: nothing written, status 0 with the current row |
//! | 2 | an active target, `base_rev` = its `rev` | applied, `rev + 1`, status 0 with the new row |
//! | 3 | no active target, `base_rev` 0 or the current `rev`, action set | applied, `rev + 1`, status 0 with the new row |
//! | 4 | no active target, action clear | nothing written, status 0 with the current row |
//! | 5 | anything else | status 5013 (`target_conflict`) with the current row |
//!
//! An active target counts until its day is over: when the market rolls to a later trading day
//! the target ends with an `expire` record that carries the buy and sell totals of its day (taken
//! from the books before they roll; all 0 when the market was never on that day, the service
//! having been down through it). A late fill that changes the totals of an ended day writes a
//! `revise` record for the target that expired on it, with the new totals: same version, the next
//! revision number (1, 2, …). Replaying the WAL applies these records as they are; the `Rollover`
//! record itself ends no target. A crash between the two leaves a target of an earlier day active
//! (or a revision unwritten): recovery writes the missing record.
//!
//! | Other answers | Status |
//! |---|---|
//! | `[targets] enabled = false` (a change, or query kind 8) | 4004 (`unsupported_message`), empty |
//! | a market other than A-shares, or a symbol that is not an A-share code | 5014 (`target_rejected`), empty |
//! | an amount above `[targets] max_amount` | 5014, empty |
//! | a new active target beyond `[targets] max_per_account` of the account on the target day (replacing one does not add) | 5014, empty |
//! | the WAL record cannot be written or synced to disk | 6000 (`service_not_ready`), empty |
//! | the engine does not answer within 5 s or is stopping | 6000, empty |
//!
//! The reason of a 5014 is only in the log (`position.targets: rejected … rsn=…`).
//!
//! A change is written to the WAL ([`crate::store::wal::TargetRec`]) and synced before it is
//! answered; the snapshot keeps every key ever changed (its version, active target, last event
//! and last expiry), so versions survive restarts and replaying the WAL rebuilds the same book.
//! The target day of a change is decided when it arrives ([`day`]) and recorded in it; replay
//! never consults the clock.
//!
//! A row of query kind 8 carries the day's buy and sell totals of the symbol (every trade class
//! added up, gross of charges) and their trading day `legs_day`; while the target day has not
//! begun (a target set after the close for the next trading day) `legs_day` and the totals are 0.
//!
//! | Module | Responsibility |
//! |---|---|
//! | [`book`] | [`TargetBook`]: versions, active targets, the version rules, applying records |
//! | [`day`] | The target-day rule and the [`TargetCalendar`] it reads |
//! | [`calendar`] | [`PositionCalendar`]: the trading calendar (kunlun-quote's over K18, its cache, the holiday file) |
//! | [`server`] | [`TargetServer`]: K15 `0x19` changes, each answered on its own task |
//!
//! Log events: `position.targets: set|clear|rejected|conflict|replay|expire|expired|revised|wal.failed|sync.failed|apply.failed|calendar.exhausted`;
//! the calendar logs as `position.calendar` ([`calendar`]).

pub mod book;
pub mod calendar;
pub mod day;
pub mod server;

use kunlun_common::position::Amount;

pub use book::{ActiveTarget, Change, Decision, KeyState, LastEvent, LastExpire, TargetBook, TargetKey, TargetsDto};
pub use calendar::{CalendarLinkKind, CalendarOrigin, PositionCalendar};
pub use day::{target_day, TargetCalendar};
pub use server::TargetServer;

use crate::config::TargetsConfig;

/// Default `[targets] max_amount`, in currency units.
pub const DEFAULT_MAX_AMOUNT_UNITS: i64 = 10_000_000_000;
/// Default `[targets] max_per_account`.
pub const DEFAULT_MAX_PER_ACCOUNT: u32 = 200;

/// Settings of `[targets]` the engine uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetsSettings {
    /// Whether changes and query kind 8 are answered.
    pub enabled: bool,
    /// Largest target amount, in currency units.
    pub max_amount: Amount,
    /// Most active targets of one account on one target day.
    pub max_per_account: u32,
}

impl Default for TargetsSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            max_amount: Amount::from_units(DEFAULT_MAX_AMOUNT_UNITS),
            max_per_account: DEFAULT_MAX_PER_ACCOUNT,
        }
    }
}

impl TargetsSettings {
    /// Settings of `cfg`.
    pub fn from_config(cfg: &TargetsConfig) -> Self {
        Self {
            enabled: cfg.enabled,
            max_amount: cfg.max_amount,
            max_per_account: cfg.max_per_account,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use chrono::{DateTime, Utc};
    use kunlun_common::account_id::FullAccount;
    use kunlun_common::error::RejectCode;
    use kunlun_common::market::{Market, Price};
    use kunlun_common::order_types::Side;
    use kunlun_common::position::{
        Ccy, ChargeSource, Charges, PositionKey, PositionTarget, SymbolKey, TargetSnapshot, TargetSource, TradeClass,
    };
    use kunlun_common::wire::client::{Query, QueryBody, QueryKind, QueryResponse, TargetAction, TargetSet};

    use super::*;
    use crate::config::PositionConfig;
    use crate::engine::actor::{Clock, Engine, EngineSettings};
    use crate::engine::{Fill, FillSource};
    use crate::metrics::PositionMetrics;
    use crate::query::{client, system, views::PnlFilter};
    use crate::store::dead_letter::DeadLetterWriter;

    fn time(rfc3339: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(rfc3339).unwrap().with_timezone(&Utc)
    }

    fn acct() -> FullAccount {
        "A0010000001".parse().unwrap()
    }

    /// An engine with targets enabled at `at`, and the hand of its clock.
    fn engine(dir: &Path, at: &str) -> (Engine, Arc<Mutex<DateTime<Utc>>>) {
        let mut cfg = PositionConfig::default();
        cfg.position.data_dir = dir.join("position");
        cfg.position.wal_initial_mb = 1;
        cfg.rollover.grace_ms = 0;
        cfg.targets.enabled = true;
        let now = Arc::new(Mutex::new(time(at)));
        let hand = now.clone();
        let clock: Clock = Arc::new(move || *hand.lock().unwrap());
        let metrics = Arc::new(PositionMetrics::default());
        let dl = Arc::new(DeadLetterWriter::new(&cfg.position.data_dir));
        let (mut e, _) = Engine::recover(
            EngineSettings::from_config(&cfg),
            cfg.ledger_settings().unwrap(),
            cfg.charges.model().unwrap(),
            dl,
            metrics,
            clock,
        )
        .unwrap();
        e.check_days();
        (e, now)
    }

    fn fill(seq: u64, class: TradeClass, side: Side, qty: i64, px: &str) -> Fill {
        let px: Price = px.parse().unwrap();
        Fill {
            exec_id: Arc::from(format!("A20261106{seq:010}").as_str()),
            exec_seq: seq,
            trading_day: 20261106,
            order_id: seq,
            key: PositionKey::new(acct(), SymbolKey::new(Market::CnA, "600519"), class),
            ccy: Ccy::CNY,
            side,
            qty,
            px,
            amount: Amount::of(&px, qty).unwrap(),
            ch: Charges::ZERO,
            ch_source: ChargeSource::Config,
            transact_time_us: 1,
            cum_qty: u64::try_from(qty).unwrap(),
            order_qty: u64::try_from(qty).unwrap(),
            source: FillSource::Live,
        }
    }

    fn target(symbol: &str, side: Side, amount_minor: u64, base_rev: u32) -> PositionTarget {
        PositionTarget {
            session_id: 7,
            set: TargetSet {
                full_account: acct(),
                request_id: 12,
                market: Market::CnA,
                symbol: symbol.into(),
                action: TargetAction::Set,
                side: Some(side),
                amount_minor,
                base_rev,
                note: String::new(),
            },
        }
    }

    fn row(a: &QueryResponse) -> &TargetSnapshot {
        match &a.body {
            QueryBody::Targets(rows) if rows.len() == 1 => &rows[0],
            other => panic!("not one target row: {other:?}"),
        }
    }

    #[test]
    fn rows_add_up_every_trade_class_and_wait_for_the_target_day() {
        let dir = tempfile::tempdir().unwrap();
        // Friday 2026-11-06 10:00 Shanghai.
        let (mut e, clock) = engine(dir.path(), "2026-11-06T02:00:00Z");
        e.apply_fill(&fill(1, TradeClass::Cash, Side::Buy, 1000, "1705.00"))
            .unwrap();
        e.apply_fill(&fill(2, TradeClass::MarginBuy, Side::Buy, 200, "1700.00"))
            .unwrap();
        e.apply_fill(&fill(3, TradeClass::Cash, Side::Sell, 200, "1712.00"))
            .unwrap();
        let rows = e.target_rows(&acct());
        assert_eq!(rows.len(), 1, "one row per symbol, whatever the trade classes");
        let r = &rows[0];
        assert_eq!(
            (r.symbol.as_str(), r.ccy, r.trading_day, r.side, r.rev, r.source),
            ("600519", Ccy::CNY, 20261106, None, 0, TargetSource::None)
        );
        assert_eq!(
            (r.legs_day, r.day_buy_qty, r.day_buy_amt, r.day_sell_qty, r.day_sell_amt),
            (
                20261106,
                1200,
                Amount::from_units(2_045_000),
                200,
                Amount::from_units(342_400)
            )
        );

        // A target of today carries today's totals.
        let a = e.apply_target(&target("600519", Side::Buy, 300_000_000, 0));
        assert_eq!((a.request_id, a.status, a.is_last), (12, 0, true));
        let r = row(&a);
        assert_eq!(
            (r.trading_day, r.side, r.amount, r.rev, r.source, r.set_session_id),
            (
                20261106,
                Some(Side::Buy),
                Amount::from_units(3_000_000),
                1,
                TargetSource::Client,
                7
            )
        );
        assert_eq!(
            (r.legs_day, r.day_buy_qty, r.day_sell_amt),
            (20261106, 1200, Amount::from_units(342_400))
        );
        // A symbol without a position has a row while its target is active.
        let a = e.apply_target(&target("000001", Side::Sell, 100, 0));
        assert_eq!(
            (row(&a).ccy, row(&a).legs_day, row(&a).day_buy_qty),
            (Ccy::CNY, 20261106, 0)
        );
        let rows = e.target_rows(&acct());
        assert_eq!(
            rows.iter().map(|r| r.symbol.as_str()).collect::<Vec<_>>(),
            ["000001", "600519"]
        );
        assert!(e.target_rows(&"A0010000002".parse().unwrap()).is_empty());

        // After the close a change belongs to Monday: its totals wait for that day.
        *clock.lock().unwrap() = time("2026-11-06T08:00:00Z");
        assert_eq!(e.target_day(Market::CnA), 20261109);
        let a = e.apply_target(&target("600519", Side::Buy, 400_000_000, 1));
        let r = row(&a);
        assert_eq!(
            (r.trading_day, r.rev, r.prev_side, r.prev_amount),
            (20261109, 2, Some(Side::Buy), Amount::from_units(3_000_000))
        );
        assert_eq!(
            (r.legs_day, r.day_buy_qty, r.day_buy_amt, r.day_sell_qty),
            (0, 0, Amount::ZERO, 0)
        );
        let a = e.apply_target(&target("600000", Side::Buy, 100, 0));
        assert_eq!((row(&a).trading_day, row(&a).legs_day), (20261109, 0));
        assert_eq!(e.target_rows(&acct()).len(), 3);
        assert_eq!(PositionMetrics::get(&e.metrics.target_writes), 4);
        assert_eq!(PositionMetrics::get(&e.metrics.targets_active), 3);

        // Query kind 8 answers the same rows; FX targets are refused.
        let q = Query {
            full_account: acct(),
            request_id: 31,
            kind: QueryKind::Targets,
        };
        let parts = client::answer(&e, &q);
        assert_eq!((parts.len(), parts[0].status), (1, 0));
        assert_eq!(parts[0].body, QueryBody::Targets(e.target_rows(&acct())));
        let fx = PositionTarget {
            set: TargetSet {
                market: Market::Fx,
                symbol: "USDJPY".into(),
                ..target("600519", Side::Buy, 1, 0).set
            },
            ..target("600519", Side::Buy, 1, 0)
        };
        let a = e.apply_target(&fx);
        assert_eq!(
            (a.status, &a.body),
            (RejectCode::TargetRejected.as_u16(), &QueryBody::Empty)
        );
        assert_eq!(PositionMetrics::get(&e.metrics.target_rejects), 1);
    }

    #[test]
    fn positions_with_the_days_fills_matched_are_answered_with_body_kind_9() {
        let dir = tempfile::tempdir().unwrap();
        let (mut e, _) = engine(dir.path(), "2026-11-06T02:00:00Z");
        // 1,000 bought at 1,705.00 and 1,000 at 1,710.00, then 1,500 sold at 1,712.00: the sale
        // takes the oldest buys first, so 500 bought at 1,710.00 are left unmatched.
        e.apply_fill(&fill(1, TradeClass::Cash, Side::Buy, 1000, "1705.00"))
            .unwrap();
        e.apply_fill(&fill(2, TradeClass::Cash, Side::Buy, 1000, "1710.00"))
            .unwrap();
        e.apply_fill(&fill(3, TradeClass::Cash, Side::Sell, 1500, "1712.00"))
            .unwrap();
        let q = |kind| Query {
            full_account: acct(),
            request_id: 7,
            kind,
        };
        let parts = client::answer(&e, &q(QueryKind::PositionsIntraday));
        let QueryBody::PositionsIntraday(rows) = &parts[0].body else {
            panic!("{parts:?}");
        };
        let plain = client::answer(&e, &q(QueryKind::Positions));
        let QueryBody::Positions(positions) = &plain[0].body else {
            panic!("{plain:?}");
        };
        assert_eq!(
            rows.iter().map(|r| r.position.clone()).collect::<Vec<_>>(),
            *positions,
            "the same positions as kind 5"
        );
        let f = rows[0].intraday.expect("every fill of the day is kept");
        assert_eq!((f.round_qty, f.open_qty), (1500, 500));
        assert_eq!(
            (f.round_buy_amt, f.round_sell_amt, f.open_cost),
            (
                Amount::from_units(2_560_000),
                Amount::from_units(2_568_000),
                Amount::from_units(855_000)
            )
        );
        assert_eq!(f.realized(), Amount::from_units(8_000));
    }

    #[test]
    fn cash_is_answered_as_kunlun_system_sees_it_and_targets_only_when_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let (mut e, _) = engine(dir.path(), "2026-11-06T02:00:00Z");
        e.apply_fill(&fill(1, TradeClass::Cash, Side::Buy, 1000, "1705.00"))
            .unwrap();
        let q = |kind| Query {
            full_account: acct(),
            request_id: 5,
            kind,
        };
        let parts = client::answer(&e, &q(QueryKind::AccountCash));
        let QueryBody::Cash(cash) = &parts[0].body else {
            panic!("{parts:?}");
        };
        let k27 = system::cash_rows(
            &e,
            &PnlFilter {
                account: Some(acct()),
                ..PnlFilter::default()
            },
            None,
        );
        assert_eq!(cash.len(), 1);
        assert_eq!(k27.len(), 1);
        let (c, k) = (&cash[0], &k27[0]);
        assert_eq!(
            (c.ccy, c.transfers, c.flows, c.cash, c.orders, c.margin, c.recallable),
            (k.ccy, k.transfers, k.flows, k.cash, k.orders, k.margin, k.recallable)
        );
        assert_eq!(c.flows, Amount::from_units(-1_705_000));
        // Disabled: changes and kind 8 are not served, cash still is.
        e.settings.targets.enabled = false;
        let records = e.wal().records();
        let a = e.apply_target(&target("600519", Side::Buy, 100, 0));
        assert_eq!(
            (a.status, &a.body),
            (RejectCode::UnsupportedMessage.as_u16(), &QueryBody::Empty)
        );
        assert_eq!(
            client::answer(&e, &q(QueryKind::Targets))[0].status,
            RejectCode::UnsupportedMessage.as_u16()
        );
        assert_eq!(client::answer(&e, &q(QueryKind::AccountCash))[0].status, 0);
        assert!(e.targets().is_empty());
        assert_eq!(e.wal().records(), records, "nothing reached the WAL");
    }
}
