//! Replacing an A-share order the way its market allows: the exchanges take no replace, and the
//! account service refuses one also for an order in its off-hours queue, so the window cancels the
//! order and sends a new one ([`ClientAmend`]).
//!
//! The new order copies the old one's symbol, side, limit order type and time in force; the
//! replace form's change takes the place of one field ([`AmendTerms::of`]): a new price with the old
//! total quantity, or a new total quantity at the old price. What the old order filled stays
//! filled, so the new order is the total less the old order's filled quantity once its cancel was
//! confirmed; a buy is cut to whole lots ([`AmendTerms::qty_after`]).
//!
//! The steps ([`AmendStage`]):
//!
//! 1. **Cancelling**: only the cancel is sent. The old order cancelled (by a report, a status or a
//!    snapshot) sends the new order. The order filled or otherwise ended, the cancel refused
//!    ([`ClientAmend::on_cancel_rejected`]), or no confirmation within [`CANCEL_WAIT_US`] end the
//!    replace without a new order ([`AmendStop`]); so does nothing left to send.
//! 2. **Sending**: the new order is sent and waits for the ClOrdID the server gives it.
//! 3. **Done** with the new order's ClOrdID, which the window puts into the replace and cancel
//!    forms that still name the old order, so the new order can be replaced in turn; or
//!    **Stopped** when the new order could not be sent or was refused.
//!
//! One replace of this kind runs at a time. Nothing here sends anything: [`ClientAmend::step`]
//! says what the window is to send.

use kunlun_client::{NewOrderRequest, OrdStatus, OrdType, Price, ReplaceChange, Side, TimeInForce};

use super::lots::SHARES_PER_LOT;
use super::orders::{OrderBook, OrderRow};

/// How long the cancel may stay unconfirmed before the replace ends without a new order
/// (microseconds).
pub const CANCEL_WAIT_US: u64 = 15_000_000;

/// What the new order copies from the old one, with the replace's change in place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AmendTerms {
    /// Symbol
    pub symbol: String,
    /// Side
    pub side: Side,
    /// Time in force
    pub tif: TimeInForce,
    /// Limit price: the new one for a price change, the old order's otherwise
    pub price: Price,
    /// Total quantity in shares, filled shares of the old order included: the new one for a
    /// quantity change, the old order's otherwise
    pub total: u64,
}

impl AmendTerms {
    /// The terms of replacing `row` with `change`; `None` without the order's side, or for a
    /// quantity change of an order without a limit price.
    pub fn of(row: &OrderRow, change: ReplaceChange) -> Option<Self> {
        let side = row.side?;
        let old_price = row.price.filter(|_| row.ord_type.is_none_or(|t| t == OrdType::Limit));
        let (price, total) = match change {
            ReplaceChange::Price(p) => (p, row.qty),
            ReplaceChange::Qty(q) => (old_price?, q),
        };
        Some(Self {
            symbol: row.symbol.clone(),
            side,
            tif: row.tif.unwrap_or(TimeInForce::Day),
            price,
            total,
        })
    }

    /// Shares of the new order once the old one filled `filled` shares: what is left of the total,
    /// a buy cut to whole lots.
    pub fn qty_after(&self, filled: u64) -> u64 {
        let left = self.total.saturating_sub(filled);
        match self.side {
            Side::Buy => left - left % SHARES_PER_LOT,
            Side::Sell => left,
        }
    }

    /// The new order of `qty` shares.
    pub fn request(&self, qty: u64) -> NewOrderRequest {
        NewOrderRequest::limit(None, self.symbol.clone(), self.side, self.price, qty).with_tif(self.tif)
    }
}

/// Why a replace ended without a new order, or with one that did not go through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AmendStop {
    /// The old order filled completely before it was cancelled
    Filled,
    /// The old order ended otherwise (expired, rejected, done for the day)
    Ended(OrdStatus),
    /// The cancel was refused
    CancelRejected,
    /// The cancel was not confirmed within [`CANCEL_WAIT_US`]
    Timeout,
    /// Nothing was left to send after what the old order filled
    NothingLeft,
    /// The new order could not be sent; the error in words
    NotSent(String),
    /// The new order was refused
    NewRejected,
}

/// Where a replace stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AmendStage {
    /// The cancel was sent at `sent_us` with `cancel_ref`; waiting for the old order to be
    /// cancelled
    Cancelling {
        /// `client_ref` of the cancel
        cancel_ref: u32,
        /// When the cancel was sent (unix microseconds)
        sent_us: u64,
    },
    /// The old order was cancelled and a new order of `qty` shares is being sent (`client_ref`
    /// `None`) or was sent; waiting for its ClOrdID
    Sending {
        /// `client_ref` of the new order once sent
        client_ref: Option<u32>,
        /// Shares of the new order
        qty: u64,
    },
    /// The new order of `qty` shares has the ClOrdID `client_order_id`
    Done {
        /// The new order's ClOrdID
        client_order_id: String,
        /// Shares of the new order
        qty: u64,
    },
    /// The replace ended there
    Stopped(AmendStop),
}

/// What the window is to do after a [`ClientAmend::step`].
#[derive(Debug, Clone, PartialEq)]
pub enum AmendStep {
    /// Nothing yet
    Wait,
    /// Send this new order and report it with [`ClientAmend::on_sent`]
    Send(NewOrderRequest),
    /// The replace has just ended (done or stopped)
    Ended,
}

/// One replace of an A-share order done as a cancel and a new order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientAmend {
    /// `order_id` of the old order
    pub order_id: u64,
    /// ClOrdID of the old order
    pub client_order_id: String,
    /// What the new order is
    pub terms: AmendTerms,
    /// Where it stands
    pub stage: AmendStage,
}

impl ClientAmend {
    /// A replace of the order `order_id` (ClOrdID `client_order_id`) with `terms` whose cancel was
    /// sent with `cancel_ref` at `now_us`.
    pub fn start(order_id: u64, client_order_id: &str, terms: AmendTerms, cancel_ref: u32, now_us: u64) -> Self {
        Self {
            order_id,
            client_order_id: client_order_id.to_string(),
            terms,
            stage: AmendStage::Cancelling {
                cancel_ref,
                sent_us: now_us,
            },
        }
    }

    /// Whether the replace still runs: its cancel or its new order waits for an answer.
    pub fn is_active(&self) -> bool {
        matches!(self.stage, AmendStage::Cancelling { .. } | AmendStage::Sending { .. })
    }

    /// `client_ref` of the cancel while it waits for its confirmation.
    pub fn cancel_ref(&self) -> Option<u32> {
        match self.stage {
            AmendStage::Cancelling { cancel_ref, .. } => Some(cancel_ref),
            _ => None,
        }
    }

    /// The ClOrdID of the new order once the replace is done.
    pub fn new_client_order_id(&self) -> Option<&str> {
        match &self.stage {
            AmendStage::Done { client_order_id, .. } => Some(client_order_id),
            _ => None,
        }
    }

    /// The cancel was refused: the replace ends without a new order. Returns whether it was
    /// waiting for the cancel.
    pub fn on_cancel_rejected(&mut self) -> bool {
        if self.cancel_ref().is_none() {
            return false;
        }
        self.stage = AmendStage::Stopped(AmendStop::CancelRejected);
        true
    }

    /// The new order was sent with `client_ref`, or could not be sent (`Err` with the error in
    /// words).
    pub fn on_sent(&mut self, result: Result<u32, String>) {
        let AmendStage::Sending { client_ref: None, qty } = self.stage else {
            return;
        };
        self.stage = match result {
            Ok(r) => AmendStage::Sending {
                client_ref: Some(r),
                qty,
            },
            Err(e) => AmendStage::Stopped(AmendStop::NotSent(e)),
        };
    }

    /// Moves the replace on with the order list `book` at `now_us` (see the module documentation).
    pub fn step(&mut self, book: &OrderBook, now_us: u64) -> AmendStep {
        match self.stage.clone() {
            AmendStage::Cancelling { sent_us, .. } => {
                let old = book.find(self.order_id);
                match old.map(|r| r.status) {
                    Some(OrdStatus::Canceled) => {
                        let qty = self.terms.qty_after(old.map_or(0, |r| r.cum_qty));
                        if qty == 0 {
                            return self.stop(AmendStop::NothingLeft);
                        }
                        self.stage = AmendStage::Sending { client_ref: None, qty };
                        AmendStep::Send(self.terms.request(qty))
                    }
                    Some(OrdStatus::Filled) => self.stop(AmendStop::Filled),
                    Some(s) if s.is_terminal() => self.stop(AmendStop::Ended(s)),
                    _ if now_us >= sent_us.saturating_add(CANCEL_WAIT_US) => self.stop(AmendStop::Timeout),
                    _ => AmendStep::Wait,
                }
            }
            AmendStage::Sending {
                client_ref: Some(r),
                qty,
            } => match book.find_by_client_ref(r) {
                Some(row) if row.status == OrdStatus::Rejected => self.stop(AmendStop::NewRejected),
                Some(row) if !row.client_order_id.is_empty() => {
                    self.stage = AmendStage::Done {
                        client_order_id: row.client_order_id.clone(),
                        qty,
                    };
                    AmendStep::Ended
                }
                _ => AmendStep::Wait,
            },
            AmendStage::Sending { client_ref: None, .. } | AmendStage::Done { .. } | AmendStage::Stopped(_) => {
                AmendStep::Wait
            }
        }
    }

    fn stop(&mut self, why: AmendStop) -> AmendStep {
        self.stage = AmendStage::Stopped(why);
        AmendStep::Ended
    }

    /// Microseconds from `now_us` until an unconfirmed cancel ends the replace; `None` unless the
    /// cancel waits.
    pub fn timeout_in(&self, now_us: u64) -> Option<u64> {
        match self.stage {
            AmendStage::Cancelling { sent_us, .. } => {
                Some(sent_us.saturating_add(CANCEL_WAIT_US).saturating_sub(now_us))
            }
            _ => None,
        }
    }
}

/// The terms of replacing the listed order `row` with `change`, when it can be replaced this way.
pub fn amend_terms(row: Option<&OrderRow>, change: ReplaceChange) -> Option<AmendTerms> {
    AmendTerms::of(row?, change)
}

#[cfg(test)]
mod tests {
    use kunlun_client::common::wire::client::MsgType;
    use kunlun_client::{ExecEvent, ExecType, Reject};

    use super::*;
    use crate::model::tests::{exec, status};

    fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    /// The order list with one open buy of 5 lots at 1455.00 sent from here (`client_ref` 1),
    /// numbered 7 with ClOrdID `OLD`.
    fn book() -> OrderBook {
        let mut b = OrderBook::default();
        b.on_order_sent(
            1,
            &NewOrderRequest::limit(None, "600519", Side::Buy, px("1455.00"), 500),
            1,
        );
        b.apply_status(&status(7, "OLD", 1, OrdStatus::New, 0, 2));
        b
    }

    /// A report of order 7 (500 shares) with `cum` shares filled, the order now `ord_status`, at
    /// `ts` milliseconds.
    fn report(exec_type: ExecType, ord_status: OrdStatus, cum: u64, ts: i64) -> ExecEvent {
        exec(7, "OLD", None, exec_type, ord_status, 500, cum, ts)
    }

    fn terms(change: ReplaceChange) -> AmendTerms {
        AmendTerms::of(book().find(7).unwrap(), change).unwrap()
    }

    #[test]
    fn the_new_order_copies_the_old_one_with_the_change_in_place() {
        let t = terms(ReplaceChange::Price(px("1450.00")));
        assert_eq!(
            t,
            AmendTerms {
                symbol: "600519".into(),
                side: Side::Buy,
                tif: TimeInForce::Day,
                price: px("1450.00"),
                total: 500
            }
        );
        let t = terms(ReplaceChange::Qty(800));
        assert_eq!((t.price, t.total), (px("1455.00"), 800));
        let req = t.request(300);
        assert_eq!(
            (
                req.market,
                req.symbol.as_str(),
                req.side,
                req.ord_type,
                req.tif,
                req.price,
                req.qty
            ),
            (
                None,
                "600519",
                Side::Buy,
                OrdType::Limit,
                TimeInForce::Day,
                px("1455.00"),
                300
            )
        );
        // Less what filled; a buy in whole lots, a sell as it is.
        assert_eq!([0, 100, 150, 500, 900].map(|f| t.qty_after(f)), [800, 700, 600, 300, 0]);
        let sell = AmendTerms { side: Side::Sell, ..t };
        assert_eq!(sell.qty_after(150), 650);
        // No side, or a quantity change without a limit price: no terms.
        let mut row = book().find(7).unwrap().clone();
        row.price = None;
        assert!(AmendTerms::of(&row, ReplaceChange::Qty(800)).is_none());
        assert!(AmendTerms::of(&row, ReplaceChange::Price(px("1.00"))).is_some());
        row.side = None;
        assert!(amend_terms(Some(&row), ReplaceChange::Price(px("1.00"))).is_none());
        assert!(amend_terms(None, ReplaceChange::Price(px("1.00"))).is_none());
    }

    #[test]
    fn a_confirmed_cancel_sends_the_rest_and_the_new_clordid_ends_it() {
        let mut b = book();
        let mut a = ClientAmend::start(7, "OLD", terms(ReplaceChange::Price(px("1450.00"))), 2, 1_000);
        assert!(a.is_active() && a.cancel_ref() == Some(2));
        assert_eq!(a.step(&b, 2_000), AmendStep::Wait);
        assert_eq!(a.timeout_in(2_000), Some(CANCEL_WAIT_US - 1_000));
        // 1 lot filled, then the cancel confirmed: 4 lots go out at the new price.
        b.apply_exec(&report(ExecType::Trade, OrdStatus::PartiallyFilled, 100, 10));
        assert_eq!(a.step(&b, 3_000), AmendStep::Wait);
        b.apply_exec(&report(ExecType::Canceled, OrdStatus::Canceled, 100, 20));
        let AmendStep::Send(req) = a.step(&b, 4_000) else {
            panic!("{:?}", a.stage)
        };
        assert_eq!((req.price, req.qty), (px("1450.00"), 400));
        assert_eq!(
            a.stage,
            AmendStage::Sending {
                client_ref: None,
                qty: 400
            }
        );
        assert_eq!(a.step(&b, 4_100), AmendStep::Wait, "nothing is sent twice");
        assert_eq!((a.cancel_ref(), a.timeout_in(4_100)), (None, None));
        a.on_sent(Ok(3));
        b.on_order_sent(3, &req, 5_000);
        assert_eq!(a.step(&b, 5_000), AmendStep::Wait);
        b.apply_status(&status(8, "NEW", 3, OrdStatus::New, 0, 6_000));
        assert_eq!(a.step(&b, 6_000), AmendStep::Ended);
        assert_eq!((a.new_client_order_id(), a.is_active()), (Some("NEW"), false));
        assert_eq!(
            a.stage,
            AmendStage::Done {
                client_order_id: "NEW".into(),
                qty: 400
            }
        );
        assert_eq!(a.step(&b, 7_000), AmendStep::Wait);
    }

    #[test]
    fn a_replace_ends_without_a_new_order_when_the_cancel_does_not_go_through() {
        let start = || ClientAmend::start(7, "OLD", terms(ReplaceChange::Qty(500)), 2, 1_000);
        // Filled before the cancel.
        let mut b = book();
        b.apply_exec(&report(ExecType::Trade, OrdStatus::Filled, 500, 10));
        let mut a = start();
        assert_eq!(
            (a.step(&b, 2_000), &a.stage),
            (AmendStep::Ended, &AmendStage::Stopped(AmendStop::Filled))
        );
        // Expired.
        let mut b = book();
        b.apply_exec(&report(ExecType::Expired, OrdStatus::Expired, 0, 10));
        let mut a = start();
        a.step(&b, 2_000);
        assert_eq!(a.stage, AmendStage::Stopped(AmendStop::Ended(OrdStatus::Expired)));
        // The cancel refused.
        let mut a = start();
        assert!(a.on_cancel_rejected());
        assert_eq!(a.stage, AmendStage::Stopped(AmendStop::CancelRejected));
        assert!(!a.on_cancel_rejected(), "only while the cancel waits");
        // No confirmation in time.
        let mut a = start();
        assert_eq!(a.step(&book(), 1_000 + CANCEL_WAIT_US - 1), AmendStep::Wait);
        assert_eq!(a.step(&book(), 1_000 + CANCEL_WAIT_US), AmendStep::Ended);
        assert_eq!(
            (a.stage.clone(), a.timeout_in(0)),
            (AmendStage::Stopped(AmendStop::Timeout), None)
        );
        // Everything of the new total already filled.
        let mut b = book();
        b.apply_exec(&report(ExecType::Trade, OrdStatus::PartiallyFilled, 300, 10));
        b.apply_exec(&report(ExecType::Canceled, OrdStatus::Canceled, 300, 20));
        let mut a = ClientAmend::start(7, "OLD", terms(ReplaceChange::Qty(300)), 2, 1_000);
        a.step(&b, 2_000);
        assert_eq!(a.stage, AmendStage::Stopped(AmendStop::NothingLeft));
    }

    #[test]
    fn a_new_order_not_sent_or_refused_stops_the_replace() {
        let mut b = book();
        b.apply_exec(&report(ExecType::Canceled, OrdStatus::Canceled, 0, 20));
        let mut a = ClientAmend::start(7, "OLD", terms(ReplaceChange::Price(px("1450.00"))), 2, 1_000);
        assert!(matches!(a.step(&b, 2_000), AmendStep::Send(_)));
        a.on_sent(Err("connection closed".into()));
        assert_eq!(
            a.stage,
            AmendStage::Stopped(AmendStop::NotSent("connection closed".into()))
        );
        let mut a = ClientAmend::start(7, "OLD", terms(ReplaceChange::Price(px("1450.00"))), 2, 1_000);
        let AmendStep::Send(req) = a.step(&b, 2_000) else {
            panic!()
        };
        a.on_sent(Ok(3));
        b.on_order_sent(3, &req, 3_000);
        b.apply_reject(&Reject {
            client_ref: 3,
            code: 5015,
            ref_msg_type: MsgType::NewOrder.as_u8(),
            text: "risk".into(),
        });
        assert_eq!(a.step(&b, 4_000), AmendStep::Ended);
        assert_eq!(a.stage, AmendStage::Stopped(AmendStop::NewRejected));
    }
}
