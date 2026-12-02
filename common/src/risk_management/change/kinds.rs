//! Account change events (`Change`) and report variants (`ReplyKind`).

use std::sync::Arc;

use crate::market::Price;
use crate::order_types::Side;
use crate::risk_management::types::AccountKey;
use crate::wire::order::{OrderCancel, OrderNew, OrderReplace};

/// Change in an order's leaves quantity across a report, using FIX 4.4 quantity
/// semantics; see [`crate::engine::ExecReport`].
///
/// Canceled, expired, or reduced quantity equals `before - after`. Risk controls
/// apply only this delta so terminal and reduction reports commute with fills
/// arriving out of order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeavesChange {
    /// Leaves quantity before the report.
    pub before: u64,
    /// Leaves quantity after the report.
    pub after: u64,
}

impl LeavesChange {
    /// Terminal report (150=4/C/8/3): prior leaves = `38 - 14`; new leaves = Tag 151 (zero).
    pub fn closing(order_qty: u64, cum_qty: u64, leaves_qty: u64) -> Self {
        Self {
            before: order_qty.saturating_sub(cum_qty),
            after: leaves_qty,
        }
    }

    /// Successful replace (150=5): prior leaves = original order quantity minus Tag 14;
    /// new leaves = Tag 151.
    pub fn replaced(original_qty: u64, cum_qty: u64, leaves_qty: u64) -> Self {
        Self {
            before: original_qty.saturating_sub(cum_qty),
            after: leaves_qty,
        }
    }

    /// Quantity change in this report.
    pub fn quantity(&self) -> u64 {
        self.before.saturating_sub(self.after)
    }
}

/// Report deduplication key from SenderCompID (49), TargetCompID (56), and MsgSeqNum (34).
///
/// These fields stay fixed on resend (`43=Y`), allowing duplicate detection. Bit 63
/// is always one; bits 32..62 hold a 31-bit FNV-1a hash of `49|56`; the low 32 bits
/// hold MsgSeqNum for inspection in logs.
///
/// Tag 34 must not reset within a trading day for a given (49,56); order must persist it.
pub fn exchange_reply_seq(sender_comp_id: &str, target_comp_id: &str, msg_seq_num: u64) -> u64 {
    const FNV_OFFSET: u32 = 0x811c_9dc5;
    const FNV_PRIME: u32 = 0x0100_0193;
    let mut hash = FNV_OFFSET;
    for byte in sender_comp_id
        .bytes()
        .chain(std::iter::once(b'|'))
        .chain(target_comp_id.bytes())
    {
        hash ^= byte as u32;
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    (1u64 << 63) | (((hash & 0x7fff_ffff) as u64) << 32) | (msg_seq_num & 0xffff_ffff)
}

/// Reason for releasing reserved risk capacity; its string is a stable audit contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseReason {
    /// Explicit downstream rejection.
    PeerReject,
    /// Send failed immediately before the packet entered the channel.
    ForwardFailed,
    /// Outbox entry expired before the packet was written to the wire.
    OutboxRetentionExpired,
    /// Dropped during sequence rebasing.
    SeqDesyncRebase,
    /// Other drop reason.
    Dropped,
}

impl ReleaseReason {
    /// Stable string for risk audit records.
    pub const fn as_str(self) -> &'static str {
        match self {
            ReleaseReason::PeerReject => "peer_reject",
            ReleaseReason::ForwardFailed => "forward_failed",
            ReleaseReason::OutboxRetentionExpired => crate::redundant_channel::DROP_REASON_OUTBOX_RETENTION_EXPIRED,
            ReleaseReason::SeqDesyncRebase => crate::redundant_channel::DROP_REASON_SEQ_DESYNC_REBASE,
            ReleaseReason::Dropped => "dropped",
        }
    }

    /// Map a channel drop reason code; unclassified reasons become [`Self::Dropped`].
    pub fn from_drop_reason(reason: &str) -> Self {
        match reason {
            "peer_reject" => ReleaseReason::PeerReject,
            "forward_failed" => ReleaseReason::ForwardFailed,
            crate::redundant_channel::DROP_REASON_OUTBOX_RETENTION_EXPIRED => ReleaseReason::OutboxRetentionExpired,
            crate::redundant_channel::DROP_REASON_SEQ_DESYNC_REBASE => ReleaseReason::SeqDesyncRebase,
            _ => ReleaseReason::Dropped,
        }
    }
}

/// Orders of one account waiting in account's off-hours queue, summed per side: what the risk
/// pre-check of a further queued order sees.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QueuedExposure {
    /// Queued orders.
    pub orders: u32,
    /// Total quantity of the queued buy orders.
    pub buy_qty: u64,
    /// Total quantity of the queued sell orders.
    pub sell_qty: u64,
    /// Notional value of the queued buy limit orders in units of
    /// 10^-[`QueuedExposure::NOTIONAL_SCALE`].
    pub buy_notional: i128,
    /// Notional value of the queued sell limit orders, in the same units.
    pub sell_notional: i128,
}

impl QueuedExposure {
    /// Decimal places of the notional values.
    pub const NOTIONAL_SCALE: u8 = 8;

    /// Add one order; a market order adds its quantity and no notional value.
    pub fn add(&mut self, side: Side, price: &Price, qty: u64) {
        let notional = notional_at_scale(price, qty, Self::NOTIONAL_SCALE);
        self.orders = self.orders.saturating_add(1);
        match side {
            Side::Buy => {
                self.buy_qty = self.buy_qty.saturating_add(qty);
                self.buy_notional = self.buy_notional.saturating_add(notional);
            }
            Side::Sell => {
                self.sell_qty = self.sell_qty.saturating_add(qty);
                self.sell_notional = self.sell_notional.saturating_add(notional);
            }
        }
    }
}

/// `price × qty` in units of 10^-`scale`, truncated toward zero; saturates on overflow.
fn notional_at_scale(price: &Price, qty: u64, scale: u8) -> i128 {
    let raw = i128::from(price.mantissa).saturating_mul(i128::from(qty));
    if price.scale <= scale {
        raw.saturating_mul(10i128.saturating_pow(u32::from(scale - price.scale)))
    } else {
        raw / 10i128.saturating_pow(u32::from(price.scale - scale))
    }
}

/// Report variant converted from FIX; see [`ReplyKind::from_exec_report`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyKind {
    /// Order acknowledgment (150=0).
    NewAck {
        /// Account.
        account: AccountKey,
        /// Order ID.
        order_id: u64,
    },
    /// New order rejected (150=8).
    NewReject {
        /// Account.
        account: AccountKey,
        /// Order ID.
        order_id: u64,
        /// Rejection reason (Tag 58).
        reason: String,
        /// Instrument symbol.
        symbol: Option<String>,
        /// Side.
        side: Option<Side>,
        /// Order price.
        price: Option<Price>,
        /// Order quantity.
        quantity: Option<u64>,
        /// Cumulative fill at rejection; release only order quantity minus filled quantity.
        filled_quantity: Option<u64>,
    },
    /// Trade execution (150=F).
    TradeReport {
        /// Account.
        account: AccountKey,
        /// Order ID.
        order_id: u64,
        /// Instrument symbol.
        symbol: String,
        /// Side.
        side: Side,
        /// Last fill quantity.
        filled_qty: u64,
        /// Last fill price.
        filled_price: Price,
        /// Deduplication key; see [`exchange_reply_seq`].
        reply_seq: Option<u64>,
    },
    /// Order ended (150=C expired or 150=3 done for day).
    OrderClosed {
        /// Account.
        account: AccountKey,
        /// Order ID.
        order_id: u64,
        /// Instrument symbol.
        symbol: String,
        /// Side.
        side: Side,
        /// Original order price.
        original_price: Option<Price>,
        /// Original order quantity.
        original_quantity: u64,
        /// Cumulative filled quantity.
        filled_quantity: u64,
        /// Change in leaves quantity.
        leaves_change: Option<LeavesChange>,
    },
    /// Cancel succeeded (150=4).
    CancelSuccess {
        /// Account.
        account: AccountKey,
        /// Order ID.
        order_id: u64,
        /// Instrument symbol.
        symbol: String,
        /// Side.
        side: Side,
        /// Original order price.
        original_price: Option<Price>,
        /// Original order quantity.
        original_quantity: u64,
        /// Filled quantity before cancellation.
        filled_quantity: u64,
        /// Change in leaves quantity.
        leaves_change: Option<LeavesChange>,
    },
    /// Replace succeeded (150=5).
    ReplaceSuccess {
        /// Account.
        account: AccountKey,
        /// Order ID.
        order_id: u64,
        /// Instrument symbol.
        symbol: String,
        /// Side.
        side: Side,
        /// Order price before replacement, from the order cache.
        original_price: Option<Price>,
        /// Order quantity before replacement, from the order cache.
        original_quantity: u64,
        /// Order price after replacement.
        new_price: Option<Price>,
        /// Total order quantity after replacement (Tag 38 = 14 + 151).
        new_quantity: u64,
        /// Cumulative filled quantity.
        filled_quantity: u64,
        /// Change in leaves quantity.
        leaves_change: Option<LeavesChange>,
        /// Deduplication key.
        reply_seq: Option<u64>,
    },
    /// Cancel rejected (35=9, 434=1).
    CancelReject {
        /// Account.
        account: AccountKey,
        /// Order ID.
        order_id: u64,
        /// Reason.
        reason: String,
    },
    /// Replace rejected (35=9, 434=2).
    ReplaceReject {
        /// Account.
        account: AccountKey,
        /// Order ID.
        order_id: u64,
        /// Reason.
        reason: String,
    },
}

impl ReplyKind {
    /// Associated account.
    pub fn account(&self) -> &AccountKey {
        match self {
            ReplyKind::NewAck { account, .. }
            | ReplyKind::NewReject { account, .. }
            | ReplyKind::TradeReport { account, .. }
            | ReplyKind::OrderClosed { account, .. }
            | ReplyKind::CancelSuccess { account, .. }
            | ReplyKind::ReplaceSuccess { account, .. }
            | ReplyKind::CancelReject { account, .. }
            | ReplyKind::ReplaceReject { account, .. } => account,
        }
    }

    /// Order ID.
    pub fn order_id(&self) -> u64 {
        match self {
            ReplyKind::NewAck { order_id, .. }
            | ReplyKind::NewReject { order_id, .. }
            | ReplyKind::TradeReport { order_id, .. }
            | ReplyKind::OrderClosed { order_id, .. }
            | ReplyKind::CancelSuccess { order_id, .. }
            | ReplyKind::ReplaceSuccess { order_id, .. }
            | ReplyKind::CancelReject { order_id, .. }
            | ReplyKind::ReplaceReject { order_id, .. } => *order_id,
        }
    }
}

/// Account change event; each account's events route to one shard for ordered processing.
///
/// Events move by value through the channel. Report variants are larger, but
/// traffic is too low to justify an extra heap allocation.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// New order.
    Order {
        /// Account.
        account: AccountKey,
        /// Order payload with an assigned `order_id`.
        order: Arc<OrderNew>,
        /// Source session; rejections return over K4 downlink `Target::Session`.
        session_id: u64,
        /// K5 payload forwarded only after risk approval.
        forward_packet: Option<Arc<Vec<u8>>>,
    },
    /// Cancel order.
    CancelOrder {
        /// Account.
        account: AccountKey,
        /// Cancel request payload.
        cancel: Arc<OrderCancel>,
        /// Source session.
        session_id: u64,
        /// K5 payload forwarded only after risk approval.
        forward_packet: Option<Arc<Vec<u8>>>,
    },
    /// Replace order.
    ReplaceOrder {
        /// Account.
        account: AccountKey,
        /// Replace request payload.
        replace: Arc<OrderReplace>,
        /// Source session.
        session_id: u64,
        /// K5 payload forwarded only after risk approval.
        forward_packet: Option<Arc<Vec<u8>>>,
    },
    /// Report.
    Reply {
        /// Account.
        account: AccountKey,
        /// Report content.
        reply: ReplyKind,
        /// Tag 11
        cl_ord_id: Option<String>,
        /// Tag 17
        exec_id: Option<String>,
    },
    /// Release reserved capacity for a new order that failed forwarding or was rejected downstream.
    ReleaseQuota {
        /// Account.
        account_key: AccountKey,
        /// Order ID.
        order_id: u64,
        /// Reason.
        reason: ReleaseReason,
    },
    /// Reverse a replace request's reserved-capacity change when it definitely did not reach downstream.
    ///
    /// Emit only when the packet was never written to the wire; after transmission,
    /// downstream processing status cannot be known.
    ReplaceQuotaRestore {
        /// Account.
        account_key: AccountKey,
        /// Original order ID.
        orig_order_id: u64,
        /// Short reason code.
        reason: String,
    },
    /// Pre-check of an order the off-hours queue is about to take or amend. It reserves
    /// nothing; the verdict goes back to the queue, and the order passes the full new-order
    /// check at its release.
    QueueCheck {
        /// Account.
        account: AccountKey,
        /// The order as it would be queued.
        order: Arc<OrderNew>,
        /// The account's other queued orders.
        exposure: QueuedExposure,
    },
    /// A queued order ended without a release (canceled or expired in the queue).
    QueueWithdrawn {
        /// Account.
        account_key: AccountKey,
        /// Order ID.
        order_id: u64,
        /// `canceled` or `expired`.
        reason: String,
    },
}

impl Change {
    /// Associated account.
    pub fn account(&self) -> AccountKey {
        match self {
            Change::Order { account, .. }
            | Change::CancelOrder { account, .. }
            | Change::ReplaceOrder { account, .. }
            | Change::Reply { account, .. }
            | Change::QueueCheck { account, .. } => account.clone(),
            Change::ReleaseQuota { account_key, .. }
            | Change::ReplaceQuotaRestore { account_key, .. }
            | Change::QueueWithdrawn { account_key, .. } => account_key.clone(),
        }
    }

    /// Construct the pre-check of an order the off-hours queue is about to take.
    pub fn queue_check(order: OrderNew, exposure: QueuedExposure) -> Self {
        Change::QueueCheck {
            account: AccountKey::from(&order.full_account),
            order: Arc::new(order),
            exposure,
        }
    }

    /// Construct from a new order.
    pub fn from_new_order(order: OrderNew, session_id: u64) -> Self {
        Change::Order {
            account: AccountKey::from(&order.full_account),
            order: Arc::new(order),
            session_id,
            forward_packet: None,
        }
    }

    /// Construct from a cancel request.
    pub fn from_cancel(cancel: OrderCancel, session_id: u64) -> Self {
        Change::CancelOrder {
            account: AccountKey::from(&cancel.full_account),
            cancel: Arc::new(cancel),
            session_id,
            forward_packet: None,
        }
    }

    /// Construct from a replace request.
    pub fn from_replace(replace: OrderReplace, session_id: u64) -> Self {
        Change::ReplaceOrder {
            account: AccountKey::from(&replace.full_account),
            replace: Arc::new(replace),
            session_id,
            forward_packet: None,
        }
    }

    /// Construct from a report.
    pub fn from_reply(reply: ReplyKind, cl_ord_id: Option<String>, exec_id: Option<String>) -> Self {
        Change::Reply {
            account: reply.account().clone(),
            reply,
            cl_ord_id,
            exec_id,
        }
    }

    /// Source session, present only for order events.
    pub fn session_id(&self) -> Option<u64> {
        match self {
            Change::Order { session_id, .. }
            | Change::CancelOrder { session_id, .. }
            | Change::ReplaceOrder { session_id, .. } => Some(*session_id),
            _ => None,
        }
    }

    /// Request ID for order events: the order ID for new orders, or the cancel/replace request ID.
    pub fn order_id(&self) -> Option<u64> {
        match self {
            Change::Order { order, .. } => Some(order.order_id),
            Change::CancelOrder { cancel, .. } => Some(cancel.order_id),
            Change::ReplaceOrder { replace, .. } => Some(replace.order_id),
            Change::Reply { reply, .. } => Some(reply.order_id()),
            Change::ReleaseQuota { order_id, .. } => Some(*order_id),
            Change::ReplaceQuotaRestore { orig_order_id, .. } => Some(*orig_order_id),
            Change::QueueCheck { order, .. } => Some(order.order_id),
            Change::QueueWithdrawn { order_id, .. } => Some(*order_id),
        }
    }

    /// Set the shared packet to forward after risk approval; no effect on non-order events.
    pub fn set_forward_packet(&mut self, packet: Arc<Vec<u8>>) {
        match self {
            Change::Order { forward_packet, .. }
            | Change::CancelOrder { forward_packet, .. }
            | Change::ReplaceOrder { forward_packet, .. } => {
                *forward_packet = Some(packet);
            }
            _ => {}
        }
    }

    /// Take the packet for forwarding, without copying when uniquely owned.
    pub fn take_forward_packet(&mut self) -> Option<Vec<u8>> {
        let fp = match self {
            Change::Order { forward_packet, .. }
            | Change::CancelOrder { forward_packet, .. }
            | Change::ReplaceOrder { forward_packet, .. } => forward_packet,
            _ => {
                return None;
            }
        };
        fp.take()
            .map(|arc| Arc::try_unwrap(arc).unwrap_or_else(|a| (*a).clone()))
    }

    /// Tag 11, present only on report events.
    pub fn cl_ord_id(&self) -> Option<&str> {
        match self {
            Change::Reply { cl_ord_id, .. } => cl_ord_id.as_deref(),
            _ => None,
        }
    }

    /// Tag 17, present only on report events.
    pub fn exec_id(&self) -> Option<&str> {
        match self {
            Change::Reply { exec_id, .. } => exec_id.as_deref(),
            _ => None,
        }
    }
}
