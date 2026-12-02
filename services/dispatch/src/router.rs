//! Routing from accounts to account links.
//!
//! There is currently one account process, so [`SingleAccountLink`] returns the same link for
//! every account. The [`AccountRouter`] trait allows a future split across account processes,
//! using account lists from HelloAck or client data to build the mapping without changing callers.

use std::sync::Arc;

use kunlun_common::account_id::FullAccount;

use crate::account_link::AccountLink;

/// Select the account link for an uplink by account.
pub trait AccountRouter: Send + Sync {
    /// Return the responsible link, or `None` if no link owns the account.
    fn route(&self, account: &FullAccount) -> Option<Arc<AccountLink>>;

    /// All links, used for readiness checks and report forwarding.
    fn links(&self) -> Vec<Arc<AccountLink>>;
}

/// Single account process: all accounts use one link.
#[derive(Debug, Clone)]
pub struct SingleAccountLink {
    link: Arc<AccountLink>,
}

impl SingleAccountLink {
    /// Wrap the sole link.
    pub fn new(link: Arc<AccountLink>) -> Self {
        Self { link }
    }
}

impl AccountRouter for SingleAccountLink {
    fn route(&self, _account: &FullAccount) -> Option<Arc<AccountLink>> {
        Some(self.link.clone())
    }

    fn links(&self) -> Vec<Arc<AccountLink>> {
        vec![self.link.clone()]
    }
}
