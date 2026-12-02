//! The `auth` view of kunlun-system's directory (K25, `[directory] enabled`).
//!
//! | Step | What |
//! |---|---|
//! | Start | the last-applied file (`[directory] last_applied`) replaces the `clients.toml` data when it exists; without either, logins answer ServiceNotReady until the first publication |
//! | Subscribe | `subscribe_directory` for `auth` at `[directory] system_addr`, again after every reconnect ([`kunlun_common::directory::consumer`]); the connection is shared with the announcements ([`crate::announce`]) |
//! | Apply | every account of the view becomes a client record (status, password hash, DMA settings); the records and the DMA source gate are replaced at once; sessions of accounts no longer active get a `ForceLogout` notice and are closed |
//! | Refuse | a view whose records do not load (bad hash, bad DMA settings) is refused and the previous one stays in use |

use std::sync::Arc;
use std::time::Duration;

use kunlun_common::customer::{AccountStatus, ClientRepository, FileClientRepository, SwappableClients};
use kunlun_common::directory::consumer::{self, ApplyView, ConsumerSettings, ViewConsumer};
use kunlun_common::directory::{DirectoryPush, DirectoryView, TxnResult, ViewData};
use kunlun_common::system_redundant_client::SystemClient;
use kunlun_common::wire::client::NotificationKind;
use kunlun_common::wire::link::CloseReason;
use tracing::{info, warn};

use crate::config::DispatchConfig;
use crate::dma_login::DmaIpGate;
use crate::session::SessionTable;
use crate::tcp::reject::notification_frame;

/// Service name in the subscription and the acknowledgments.
pub const SERVICE: &str = "kunlun-dispatch";
/// Role label of the K25 connection.
pub const ROLE: &str = "dispatch";

/// Applies `auth` views.
pub struct AuthView {
    clients: Arc<SwappableClients>,
    gate: Arc<DmaIpGate>,
    sessions: Arc<SessionTable>,
}

impl AuthView {
    /// Applies into `clients` and `gate`, closing sessions in `sessions`.
    pub fn new(clients: Arc<SwappableClients>, gate: Arc<DmaIpGate>, sessions: Arc<SessionTable>) -> Self {
        Self {
            clients,
            gate,
            sessions,
        }
    }
}

impl ApplyView for AuthView {
    fn apply(&self, push: &DirectoryPush) -> Result<Vec<TxnResult>, String> {
        let ViewData::Auth(entries) = &push.data else {
            return Err(format!("view {} is not auth", push.manifest.view.as_str()));
        };
        let records = entries.iter().map(|e| e.to_client_record()).collect();
        let settings = self.clients.current().settings().clone();
        let repo = FileClientRepository::from_records(records, settings).map_err(|e| e.to_string())?;
        self.gate.replace_from(&repo);
        self.clients.replace(repo);
        let notice = notification_frame(NotificationKind::ForceLogout, "account disabled");
        let mut closed = 0;
        for s in self.sessions.all() {
            if self.clients.status(s.full_account()) != Some(AccountStatus::Active) {
                s.deliver(notice.clone());
                if s.close(CloseReason::Other) {
                    closed += 1;
                }
            }
        }
        info!(
            "dispatch.directory: applied gen={} accounts={} dma_ip_rules={} closed_sessions={closed}",
            push.manifest.generation,
            entries.len(),
            self.gate.len()
        );
        Ok(Vec::new())
    }
}

/// The connection to kunlun-system at `[directory] system_addr`.
pub fn system_client(cfg: &DispatchConfig) -> Arc<SystemClient> {
    SystemClient::spawn(
        cfg.directory.system_addr.clone(),
        ROLE,
        cfg.redundant_channel.resolve("system"),
    )
}

/// Restores the last-applied publication and keeps the subscription at kunlun-system through
/// `client`.
pub fn start(
    cfg: &DispatchConfig,
    client: Arc<SystemClient>,
    clients: Arc<SwappableClients>,
    gate: Arc<DmaIpGate>,
    sessions: Arc<SessionTable>,
) -> Arc<ViewConsumer> {
    let d = &cfg.directory;
    let settings = ConsumerSettings {
        service: SERVICE.into(),
        view: DirectoryView::Auth,
        last_applied: d.last_applied.clone(),
        request_timeout: Duration::from_millis(d.request_timeout_ms),
        retry_interval: Duration::from_millis(d.retry_interval_ms),
    };
    let view = ViewConsumer::new(settings, Arc::new(AuthView::new(clients.clone(), gate, sessions)));
    match view.restore() {
        Some(g) => info!("dispatch.directory: restored gen={g} accounts={}", clients.len()),
        None if clients.is_ready() => info!("dispatch.directory: fallback source=clients.toml accounts={}", clients.len()),
        None => warn!("dispatch.directory: not_ready hint=\"no last-applied publication and no clients.toml: logins wait for the first publication\""),
    }
    consumer::spawn(client, view.clone());
    view
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::session::{SessionMeta, SessionTableConfig};
    use kunlun_common::directory::{AuthEntry, PublicationHeader, PublishReason};
    use kunlun_common::wire::link::SessionOrigin;

    fn push(generation: u64, status: AccountStatus) -> DirectoryPush {
        let header = PublicationHeader {
            generation,
            published_us: 1,
            reason: PublishReason::Manual,
            base_generation: None,
            ledger_hwm: 0,
            effective_days: BTreeMap::new(),
        };
        let entries = vec![AuthEntry {
            full_account: "B0010000001".parse().unwrap(),
            status,
            password_hash: None,
            dma: None,
        }];
        DirectoryPush::build(header, ViewData::Auth(entries)).unwrap()
    }

    #[tokio::test]
    async fn a_suspension_replaces_the_records_and_closes_the_sessions() {
        let clients = Arc::new(SwappableClients::new(FileClientRepository::default(), false));
        let gate = Arc::new(DmaIpGate::default());
        let sessions = SessionTable::new(SessionTableConfig {
            id_base: 1,
            queue_capacity: 8,
            slow_consumer_grace: Duration::from_millis(100),
        });
        let view = AuthView::new(clients.clone(), gate, sessions.clone());
        view.apply(&push(1, AccountStatus::Active)).unwrap();
        assert!(clients.is_ready());
        assert_eq!(
            clients.status(&"B0010000001".parse().unwrap()),
            Some(AccountStatus::Active)
        );
        let meta = SessionMeta {
            origin: SessionOrigin::Relay,
            full_account: "B0010000001".parse().unwrap(),
            peer: "127.0.0.1:5000".parse().unwrap(),
            user_id: String::new(),
            opened_ms: 1,
            rate_limit_per_sec: None,
        };
        let (_guard, handle, _out) = sessions.open(meta);
        view.apply(&push(2, AccountStatus::Suspended)).unwrap();
        assert_eq!(
            clients.status(&"B0010000001".parse().unwrap()),
            Some(AccountStatus::Suspended)
        );
        assert_eq!(handle.close_reason(), Some(CloseReason::Other));
        // A view of another kind is refused.
        let trading = DirectoryPush::build(
            PublicationHeader {
                generation: 3,
                published_us: 1,
                reason: PublishReason::Manual,
                base_generation: None,
                ledger_hwm: 0,
                effective_days: BTreeMap::new(),
            },
            ViewData::Trading(vec![]),
        )
        .unwrap();
        assert!(view.apply(&trading).is_err());
    }
}
