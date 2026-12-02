//! Constructs [`ReplyKind`] from report structures ([`crate::engine::ExecReport`] and [`crate::engine::CancelReject`]).
//!
//! After an account receives a FIX report, `fix_protocol::dialect::decode_report` decodes
//! it into one of these structures. This module then converts it to the [`ReplyKind`]
//! used by risk control and accounting.

use super::kinds::{LeavesChange, ReplyKind};
use crate::engine::{CancelReject, CxlRejResponseTo, ExecReport, ExecType};
use crate::market::Price;
use crate::risk_management::types::AccountKey;

/// Original order details required for a replace report, supplied by the order cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CachedOriginal {
    /// Original order price.
    pub price: Option<Price>,
    /// Original order quantity.
    pub quantity: u64,
}

impl ReplyKind {
    /// Constructs a reply kind from an execution report.
    ///
    /// - `reply_seq`: Deduplication key (see [`super::exchange_reply_seq`]).
    /// - `cached`: Original order from the cache, used to calculate the change in exposure
    ///   when a replace succeeds; other report types may use `None`.
    ///
    /// ExecType values outside the dialect (pending states, Restated, TradeCancel) are
    /// conservatively treated as order acknowledgments; callers should log them separately.
    pub fn from_exec_report(er: &ExecReport, reply_seq: Option<u64>, cached: Option<CachedOriginal>) -> ReplyKind {
        let account = AccountKey::from(&er.full_account);
        let order_id = er.order_id;
        let leaves_change = Some(LeavesChange::closing(er.order_qty, er.cum_qty, er.leaves_qty));
        match er.exec_type {
            ExecType::Trade => ReplyKind::TradeReport {
                account,
                order_id,
                symbol: er.symbol.clone(),
                side: er.side,
                filled_qty: er.last_qty,
                filled_price: er.last_px.unwrap_or(Price::ZERO),
                reply_seq,
            },
            ExecType::Rejected => ReplyKind::NewReject {
                account,
                order_id,
                reason: er.text.clone().unwrap_or_default(),
                symbol: Some(er.symbol.clone()),
                side: Some(er.side),
                price: er.price,
                quantity: Some(er.order_qty),
                filled_quantity: Some(er.cum_qty),
            },
            ExecType::Canceled => ReplyKind::CancelSuccess {
                account,
                order_id,
                symbol: er.symbol.clone(),
                side: er.side,
                original_price: er.price,
                original_quantity: er.order_qty,
                filled_quantity: er.cum_qty,
                leaves_change,
            },
            ExecType::Expired | ExecType::DoneForDay => ReplyKind::OrderClosed {
                account,
                order_id,
                symbol: er.symbol.clone(),
                side: er.side,
                original_price: er.price,
                original_quantity: er.order_qty,
                filled_quantity: er.cum_qty,
                leaves_change,
            },
            ExecType::Replaced => ReplyKind::ReplaceSuccess {
                account,
                order_id,
                symbol: er.symbol.clone(),
                side: er.side,
                original_price: cached.and_then(|c| c.price),
                original_quantity: cached.map_or(er.order_qty, |c| c.quantity),
                new_price: er.price,
                new_quantity: er.order_qty,
                filled_quantity: er.cum_qty,
                leaves_change: cached.map(|c| LeavesChange::replaced(c.quantity, er.cum_qty, er.leaves_qty)),
                reply_seq,
            },
            ExecType::New
            | ExecType::PendingNew
            | ExecType::PendingCancel
            | ExecType::PendingReplace
            | ExecType::Restated
            | ExecType::TradeCancel => ReplyKind::NewAck { account, order_id },
        }
    }

    /// Constructs a reply kind from a cancel or replace rejection.
    pub fn from_cancel_reject(cr: &CancelReject) -> ReplyKind {
        let account = AccountKey::from(&cr.full_account);
        match cr.response_to {
            CxlRejResponseTo::Cancel => ReplyKind::CancelReject {
                account,
                order_id: cr.order_id,
                reason: cr.text.clone(),
            },
            CxlRejResponseTo::Replace => ReplyKind::ReplaceReject {
                account,
                order_id: cr.order_id,
                reason: cr.text.clone(),
            },
        }
    }
}
