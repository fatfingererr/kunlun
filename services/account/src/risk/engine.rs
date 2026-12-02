//! Risk engine interface and default implementations.
//!
//! Each shard worker owns a `Box<dyn RiskEngine>`, and every decision passes through this
//! interface. [`RiskEngineFactory`] creates one engine per shard at startup, with access to
//! instrument and client data.
//!
//! - [`PassThroughRisk`] is the default implementation: it approves every request and retains no state.
//! - [`UnavailableRisk`] stands in when engine creation fails. It rejects order requests as
//!   "service not ready" while allowing the shard to drain reports and control messages.
//!
//! An engine is called only on its shard thread, so it needs no internal synchronization.
//! Events for a given account arrive in order.
//!
//! The worker hands the engine its messages in batches: every change of a batch is decided
//! first, then [`RiskEngine::after_batch`] makes the batch durable and publishes what it changed,
//! and only then do the verdicts leave the shard (group commit). An engine that keeps state on
//! disk refuses nothing it could not make durable: when `after_batch` fails, the batch's approved
//! new orders and replace requests are refused with 6000 instead of forwarded.
//!
//! Orders of the off-hours queue meet the engine three times: [`RiskEngine::check_queued`] as
//! the queue takes or amends one (a pre-check that reserves nothing, given the account's other
//! queued orders), [`RiskEngine::release_queued`] when one ends in the queue (canceled or
//! expired), and [`RiskEngine::check_new_order`] at its release, the authoritative check. An
//! engine that reserves capacity at queueing time must turn that reservation into its
//! new-order hold idempotently by order ID: after a restart during a release the same order may
//! be checked again.

use kunlun_common::customer::ClientRepository;
use kunlun_common::error::RejectCode;
use kunlun_common::market::Market;
use kunlun_common::product::SymbolRepository;
use kunlun_common::risk::{RiskBaseline, RiskChanged};
use kunlun_common::risk_management::{AccountKey, DirectoryUpdate, QueuedExposure, ReleaseReason, ReplyKind};
use kunlun_common::wire::order::{OrderCancel, OrderNew, OrderReplace};

/// Risk decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RiskVerdict {
    /// Approved.
    Pass,
    /// Rejected.
    Reject {
        /// Rejection code visible to the client.
        code: RejectCode,
        /// Description.
        message: String,
    },
}

impl RiskVerdict {
    /// Create a rejection with a risk rejection code.
    pub fn reject(message: impl Into<String>) -> Self {
        RiskVerdict::Reject {
            code: RejectCode::RiskRejected,
            message: message.into(),
        }
    }

    /// Whether the request was approved.
    pub fn is_pass(&self) -> bool {
        matches!(self, RiskVerdict::Pass)
    }
}

/// Risk engine.
pub trait RiskEngine: Send + 'static {
    /// Engine name for logging.
    fn name(&self) -> &'static str;

    /// Evaluate a new order after its order ID has been allocated.
    fn check_new_order(&mut self, account: &AccountKey, order: &OrderNew) -> RiskVerdict;

    /// Evaluate a replace request.
    fn check_replace(&mut self, account: &AccountKey, replace: &OrderReplace) -> RiskVerdict;

    /// Evaluate a cancel request; approved by default.
    fn check_cancel(&mut self, _account: &AccountKey, _cancel: &OrderCancel) -> RiskVerdict {
        RiskVerdict::Pass
    }

    /// Apply an execution report for a trade, cancel, replace, rejection, or close.
    fn apply_report(&mut self, _account: &AccountKey, _report: &ReplyKind) {}

    /// Restore reserved buying power when forwarding fails or downstream rejects a new order.
    fn release(&mut self, _account: &AccountKey, _order_id: u64, _reason: ReleaseReason) {}

    /// Reverse buying-power changes when a replace request definitively did not reach downstream.
    fn restore_replace(&mut self, _account: &AccountKey, _orig_order_id: u64, _reason: &str) {}

    /// Pre-check an order the off-hours queue is about to take or amend, given the account's
    /// other queued orders; approved by default.
    fn check_queued(&mut self, _account: &AccountKey, _order: &OrderNew, _queued: &QueuedExposure) -> RiskVerdict {
        RiskVerdict::Pass
    }

    /// A queued order ended without a release (`reason` is `canceled` or `expired`); nothing by
    /// default.
    fn release_queued(&mut self, _account: &AccountKey, _order_id: u64, _reason: &str) {}

    /// A newly applied directory publication (`trading` view: status, markets, risk settings of
    /// every account), after the client data was replaced; nothing by default. An engine with
    /// per-account limits takes them from the entries' `risk`.
    fn on_directory(&mut self, _update: &DirectoryUpdate) {}

    /// The baseline of a risk day as kunlun-system answered it, with the accounts of every
    /// shard; an engine takes the accounts it owns. Nothing by default.
    fn on_baseline(&mut self, _baseline: &RiskBaseline) {}

    /// Whether new orders of `market` can be checked now; the worker publishes it to the order
    /// gate after every batch. Always by default.
    fn ready(&self, _market: Market) -> bool {
        true
    }

    /// End of a batch, before its verdicts leave the shard: make what the batch wrote durable
    /// and publish what it changed. An error refuses the batch's approved new orders and replace
    /// requests with 6000. Nothing by default.
    fn after_batch(&mut self) -> anyhow::Result<()> {
        Ok(())
    }

    /// Notifications of changed risk plans (kind 6) gathered since the last call, by account;
    /// the worker sends each to every session of its account. None by default.
    fn take_notices(&mut self) -> Vec<(AccountKey, RiskChanged)> {
        Vec::new()
    }

    /// Save state periodically.
    fn checkpoint(&mut self) -> anyhow::Result<()> {
        Ok(())
    }

    /// Flush saved state to disk.
    fn fsync(&mut self) -> anyhow::Result<()> {
        Ok(())
    }
}

/// Create risk engines by shard.
pub trait RiskEngineFactory: Send + Sync {
    /// Create the engine for zero-indexed `shard`.
    fn create(
        &self,
        shard: usize,
        symbols: &dyn SymbolRepository,
        clients: &dyn ClientRepository,
    ) -> anyhow::Result<Box<dyn RiskEngine>>;
}

/// Risk engine that approves every request.
#[derive(Debug, Default, Clone, Copy)]
pub struct PassThroughRisk;

impl RiskEngine for PassThroughRisk {
    fn name(&self) -> &'static str {
        "pass_through"
    }

    fn check_new_order(&mut self, _account: &AccountKey, _order: &OrderNew) -> RiskVerdict {
        RiskVerdict::Pass
    }

    fn check_replace(&mut self, _account: &AccountKey, _replace: &OrderReplace) -> RiskVerdict {
        RiskVerdict::Pass
    }
}

/// Factory for [`PassThroughRisk`].
#[derive(Debug, Default, Clone, Copy)]
pub struct PassThroughFactory;

impl RiskEngineFactory for PassThroughFactory {
    fn create(
        &self,
        _shard: usize,
        _symbols: &dyn SymbolRepository,
        _clients: &dyn ClientRepository,
    ) -> anyhow::Result<Box<dyn RiskEngine>> {
        Ok(Box::new(PassThroughRisk))
    }
}

/// Stand-in for a failed engine: rejects every order request.
#[derive(Debug, Clone)]
pub struct UnavailableRisk {
    /// Reason engine creation failed.
    pub reason: String,
}

impl RiskEngine for UnavailableRisk {
    fn name(&self) -> &'static str {
        "unavailable"
    }

    fn check_new_order(&mut self, _account: &AccountKey, _order: &OrderNew) -> RiskVerdict {
        RiskVerdict::Reject {
            code: RejectCode::ServiceNotReady,
            message: format!("risk engine unavailable: {}", self.reason),
        }
    }

    fn check_replace(&mut self, _account: &AccountKey, _replace: &OrderReplace) -> RiskVerdict {
        RiskVerdict::Reject {
            code: RejectCode::ServiceNotReady,
            message: format!("risk engine unavailable: {}", self.reason),
        }
    }

    fn check_cancel(&mut self, _account: &AccountKey, _cancel: &OrderCancel) -> RiskVerdict {
        RiskVerdict::Reject {
            code: RejectCode::ServiceNotReady,
            message: format!("risk engine unavailable: {}", self.reason),
        }
    }

    fn ready(&self, _market: Market) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::account_id::FullAccount;
    use kunlun_common::customer::FileClientRepository;
    use kunlun_common::market::{Market, Price};
    use kunlun_common::order_types::{OrdType, Side, TimeInForce};
    use kunlun_common::product::StaticSymbolRepository;
    use kunlun_common::wire::codec::ReplaceChange;

    fn order() -> OrderNew {
        OrderNew {
            order_id: 1,
            full_account: FullAccount::from_parts("A001", "0000001").unwrap(),
            client_order_id: "c1".into(),
            market: Some(Market::Fx),
            symbol: "EURUSD".into(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            price: Price::new(108_345, 5).unwrap(),
            qty: 1_000,
        }
    }

    #[test]
    fn pass_through_passes_everything() {
        let symbols = StaticSymbolRepository::empty();
        let clients = FileClientRepository::default();
        let mut engine = PassThroughFactory.create(0, &symbols, &clients).unwrap();
        assert_eq!(engine.name(), "pass_through");
        let acct = AccountKey::new("A001", "0000001");
        assert!(engine.check_new_order(&acct, &order()).is_pass());
        let fa = order().full_account;
        let cancel = OrderCancel {
            order_id: 2,
            orig_order_id: 1,
            full_account: fa,
            client_order_id: "x".into(),
            orig_client_order_id: "c1".into(),
        };
        assert!(engine.check_cancel(&acct, &cancel).is_pass());
        let replace = OrderReplace {
            order_id: 3,
            orig_order_id: 1,
            full_account: fa,
            client_order_id: "y".into(),
            orig_client_order_id: "c1".into(),
            change: ReplaceChange::Qty(500),
        };
        assert!(engine.check_replace(&acct, &replace).is_pass());
        engine.apply_report(
            &acct,
            &ReplyKind::NewAck {
                account: acct.clone(),
                order_id: 1,
            },
        );
        engine.release(&acct, 1, ReleaseReason::PeerReject);
        engine.restore_replace(&acct, 1, "dropped");
        assert!(engine
            .check_queued(&acct, &order(), &QueuedExposure::default())
            .is_pass());
        engine.release_queued(&acct, 1, "canceled");
        assert!(Market::ALL.iter().all(|m| engine.ready(*m)));
        assert!(engine.after_batch().is_ok());
        assert!(engine.take_notices().is_empty());
        assert!(engine.checkpoint().is_ok());
        assert!(engine.fsync().is_ok());
    }

    #[test]
    fn unavailable_rejects_with_service_not_ready() {
        let mut engine = UnavailableRisk { reason: "boom".into() };
        let acct = AccountKey::new("A001", "0000001");
        match engine.check_new_order(&acct, &order()) {
            RiskVerdict::Reject { code, message } => {
                assert_eq!(code, RejectCode::ServiceNotReady);
                assert!(message.contains("boom"));
            }
            RiskVerdict::Pass => panic!("request should not pass"),
        }
        assert!(!engine.ready(Market::Fx) && !engine.ready(Market::CnA));
        assert_eq!(
            RiskVerdict::reject("x"),
            RiskVerdict::Reject {
                code: RejectCode::RiskRejected,
                message: "x".into()
            }
        );
    }
}
