//! One directory publication: the three views, their pushes (manifest and digest) and the
//! `directory_publication` row that stores them.
//!
//! | Builder | Content |
//! |---|---|
//! | [`full_views`] | every account of the state, as it is now (scheduled, catch-up and manual publications) |
//! | [`tightened_views`] | the last publication with only the changes that take effect at once: a status other than `active`, a new password hash, markets narrowed to those still allowed; everything else waits for the next full publication (security publications) |
//! | [`patched_trading`] | the last publication's `trading` view with only the `risk` and `tasks` of each account replaced by the state's now (risk and task publications; [`risk_trading`] without tasks) |
//!
//! The `tasks` of a `trading` entry are the account's assignments ([`TaskPublish::entries`]) while
//! `[tasks] enabled`; otherwise no entry carries `tasks`. They are not part of the account's own
//! state: whether a publication carries an account ([`Publication::carries`]) ignores them.
//!
//! The `risk` of a `trading` entry is the account's settings as they stand on the risk day the
//! publication belongs to, when they differ from the defaults
//! ([`crate::risk::projection::published_settings`]): a scheduled or catch-up publication starts
//! the risk day of its own Asia/Shanghai date and carries the limits and levels set before into
//! it, stamped with the new day, without the funding adjustments of the day before.
//!
//! Every account is published, closed ones included, so that a closed account's login is refused
//! as disabled rather than unknown and the number of accounts only grows. The `funding` view
//! carries the published transfers the position service has not answered; it is empty while no
//! transfer exists.

use std::collections::BTreeMap;
use std::sync::Arc;

use kunlun_common::account_id::FullAccount;
use kunlun_common::customer::{AccountStatus, DmaSettings};
use kunlun_common::directory::{
    AuthEntry, DirectoryPush, DirectoryView, FundingTransfer, PublicationHeader, PublishReason, TradingEntry, ViewData,
    ViewDigests,
};
use kunlun_common::manager::event::DirectoryPublishedEvent;
use kunlun_common::manager::model::PublicationRow;
use kunlun_common::risk::RiskDay;
use kunlun_common::system_store::Row;
use serde_json::{json, Value};

use crate::risk::projection::published_settings;
use crate::store::model::Account;
use crate::store::State;
use crate::tasks::TaskPublish;

/// Table of the publications.
pub const T_PUBLICATION: &str = "directory_publication";
/// Table of the acknowledgments.
pub const T_ACK: &str = "directory_ack";

/// What a publication says besides its entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicationMeta {
    /// Generation.
    pub generation: u64,
    /// Publication time.
    pub published_us: i64,
    /// Why.
    pub reason: PublishReason,
    /// The publication an emergency one was built on; for a risk publication, the one its
    /// `auth` and `funding` views come from (kept in the row, not in the pushes).
    pub base_generation: Option<u64>,
    /// Acting user of a manual publication.
    pub actor_user_id: Option<u64>,
    /// Newest ledger event included.
    pub ledger_hwm: u64,
    /// Per market: the trading day the funding takes effect.
    pub effective_days: BTreeMap<String, u32>,
}

/// One publication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Publication {
    meta: PublicationMeta,
    auth: BTreeMap<FullAccount, AuthEntry>,
    trading: BTreeMap<FullAccount, TradingEntry>,
    funding: Vec<FundingTransfer>,
    /// Pushes in the order of [`DirectoryView::ALL`].
    pushes: Vec<DirectoryPush>,
    /// The same, encoded (`[0x06][JSON]`).
    payloads: Vec<Arc<Vec<u8>>>,
}

fn index(view: DirectoryView) -> usize {
    match view {
        DirectoryView::Auth => 0,
        DirectoryView::Trading => 1,
        DirectoryView::Funding => 2,
    }
}

impl Publication {
    /// A publication of these entries (any order).
    pub fn build(
        meta: PublicationMeta,
        auth: Vec<AuthEntry>,
        trading: Vec<TradingEntry>,
        funding: Vec<FundingTransfer>,
    ) -> Result<Self, String> {
        let header = PublicationHeader {
            generation: meta.generation,
            published_us: meta.published_us,
            reason: meta.reason,
            base_generation: meta.base_generation.filter(|_| meta.reason == PublishReason::Emergency),
            ledger_hwm: meta.ledger_hwm,
            effective_days: meta.effective_days.clone(),
        };
        let mut pushes = Vec::with_capacity(3);
        for data in [
            ViewData::Auth(auth),
            ViewData::Trading(trading),
            ViewData::Funding(funding),
        ] {
            let push = DirectoryPush::build(header.clone(), data).map_err(|e| e.to_string())?;
            push.validate()?;
            pushes.push(push);
        }
        Self::from_parts(meta, pushes)
    }

    /// A stored publication: its row and the pushes of its three views.
    pub fn from_stored(row: &PublicationRow, mut pushes: Vec<DirectoryPush>) -> Result<Self, String> {
        pushes.sort_by_key(|p| index(p.manifest.view));
        let views: Vec<DirectoryView> = pushes.iter().map(|p| p.manifest.view).collect();
        if views != DirectoryView::ALL {
            return Err(format!(
                "publication {} is stored with the views {views:?}",
                row.generation
            ));
        }
        for p in &pushes {
            p.validate()
                .map_err(|e| format!("publication {} view {}: {e}", row.generation, p.manifest.view.as_str()))?;
            if p.manifest.generation != row.generation || p.manifest.digest != row.digests.get(p.manifest.view) {
                return Err(format!(
                    "publication {}: the stored {} push does not match its row",
                    row.generation,
                    p.manifest.view.as_str()
                ));
            }
        }
        let m = &pushes[0].manifest;
        let meta = PublicationMeta {
            generation: row.generation,
            published_us: row.published_us,
            reason: row.reason,
            base_generation: row.base_generation,
            actor_user_id: row.actor_user_id,
            ledger_hwm: row.ledger_hwm,
            effective_days: m.effective_days.clone(),
        };
        Self::from_parts(meta, pushes)
    }

    /// A publication of `meta` from its three pushes (an emergency journal record): every push
    /// must be valid and carry the generation, reason and base of `meta`.
    pub fn from_pushes(meta: PublicationMeta, mut pushes: Vec<DirectoryPush>) -> Result<Self, String> {
        pushes.sort_by_key(|p| index(p.manifest.view));
        let views: Vec<DirectoryView> = pushes.iter().map(|p| p.manifest.view).collect();
        if views != DirectoryView::ALL {
            return Err(format!("publication {} has the views {views:?}", meta.generation));
        }
        for p in &pushes {
            p.validate()
                .map_err(|e| format!("publication {} view {}: {e}", meta.generation, p.manifest.view.as_str()))?;
            let m = &p.manifest;
            if m.generation != meta.generation
                || m.reason != meta.reason
                || m.base_generation != meta.base_generation
                || m.published_us != meta.published_us
            {
                return Err(format!(
                    "publication {}: the {} push has another header",
                    meta.generation,
                    m.view.as_str()
                ));
            }
        }
        Self::from_parts(meta, pushes)
    }

    fn from_parts(meta: PublicationMeta, pushes: Vec<DirectoryPush>) -> Result<Self, String> {
        let mut auth = BTreeMap::new();
        let mut trading = BTreeMap::new();
        let mut funding = Vec::new();
        let mut payloads = Vec::with_capacity(pushes.len());
        for p in &pushes {
            match &p.data {
                ViewData::Auth(v) => auth.extend(v.iter().map(|e| (e.full_account, e.clone()))),
                ViewData::Trading(v) => trading.extend(v.iter().map(|e| (e.full_account, e.clone()))),
                ViewData::Funding(v) => funding.clone_from(v),
            }
            payloads.push(Arc::new(p.encode().map_err(|e| e.to_string())?));
        }
        Ok(Self {
            meta,
            auth,
            trading,
            funding,
            pushes,
            payloads,
        })
    }

    /// Generation.
    pub fn generation(&self) -> u64 {
        self.meta.generation
    }

    /// Publication time.
    pub fn published_us(&self) -> i64 {
        self.meta.published_us
    }

    /// Why it was published.
    pub fn reason(&self) -> PublishReason {
        self.meta.reason
    }

    /// The header.
    pub fn meta(&self) -> &PublicationMeta {
        &self.meta
    }

    /// Whether it carries the whole state (scheduled, catch-up, manual); a security or
    /// emergency publication carries the previous one plus some changes.
    pub fn is_full(&self) -> bool {
        matches!(
            self.meta.reason,
            PublishReason::Scheduled | PublishReason::CatchUp | PublishReason::Manual
        )
    }

    /// Whether it changes only the `trading` view of the publication before (a risk or task
    /// publication).
    pub fn is_patch(&self) -> bool {
        matches!(self.meta.reason, PublishReason::Risk | PublishReason::Task)
    }

    /// The views pushed to the consumers. An emergency publication changes only `auth` and
    /// `trading` (a suspension); its `funding` view is the base's and is not pushed. A risk or
    /// task publication changes only `trading`.
    pub fn pushed_views(&self) -> &'static [DirectoryView] {
        match self.meta.reason {
            PublishReason::Emergency => &[DirectoryView::Auth, DirectoryView::Trading],
            PublishReason::Risk | PublishReason::Task => &[DirectoryView::Trading],
            _ => &DirectoryView::ALL,
        }
    }

    /// The generation whose content a view not pushed carries: a risk or task publication
    /// carries the `auth` and `funding` views of the publication that last pushed them, and a
    /// consumer that does not hold that one yet gets this publication's copy. `None` for the
    /// pushed views and for the views of other publications.
    pub fn carried_from(&self, view: DirectoryView) -> Option<u64> {
        if !self.is_patch() || self.pushed_views().contains(&view) {
            return None;
        }
        Some(self.meta.base_generation.unwrap_or(self.meta.generation))
    }

    /// The generation the views a later risk or task publication carries over come from: this
    /// one, or for a risk or task publication the one it carried them from.
    pub fn source_generation(&self) -> u64 {
        if self.is_patch() {
            self.meta.base_generation.unwrap_or(self.meta.generation)
        } else {
            self.meta.generation
        }
    }

    /// The `auth` entries, by account.
    pub fn auth_entries(&self) -> impl Iterator<Item = &AuthEntry> {
        self.auth.values()
    }

    /// The `trading` entries, by account.
    pub fn trading_entries(&self) -> impl Iterator<Item = &TradingEntry> {
        self.trading.values()
    }

    /// Accounts of the `auth` view.
    pub fn account_count(&self) -> u64 {
        self.auth.len() as u64
    }

    /// The push of `view`.
    pub fn push(&self, view: DirectoryView) -> &DirectoryPush {
        &self.pushes[index(view)]
    }

    /// The encoded push of `view` (`[0x06][JSON]`).
    pub fn payload(&self, view: DirectoryView) -> Arc<Vec<u8>> {
        self.payloads[index(view)].clone()
    }

    /// Digests of the three views.
    pub fn digests(&self) -> ViewDigests {
        ViewDigests {
            auth: self.push(DirectoryView::Auth).manifest.digest.clone(),
            trading: self.push(DirectoryView::Trading).manifest.digest.clone(),
            funding: self.push(DirectoryView::Funding).manifest.digest.clone(),
        }
    }

    /// The published `auth` entry of `account`.
    pub fn auth_entry(&self, account: &FullAccount) -> Option<&AuthEntry> {
        self.auth.get(account)
    }

    /// The published `trading` entry of `account`.
    pub fn trading_entry(&self, account: &FullAccount) -> Option<&TradingEntry> {
        self.trading.get(account)
    }

    /// The published `funding` transfers.
    pub fn funding(&self) -> &[FundingTransfer] {
        &self.funding
    }

    /// Whether `a`'s current state on risk day `day` is what this publication carries (the
    /// entry's `tasks` aside).
    pub fn carries(&self, a: &Account, day: Option<RiskDay>) -> bool {
        let own = trading_entry(a, day);
        self.auth_entry(&a.full_account) == Some(&auth_entry(a))
            && self.trading_entry(&a.full_account).is_some_and(|e| {
                e.full_account == own.full_account
                    && e.status == own.status
                    && e.markets == own.markets
                    && e.name == own.name
                    && e.risk == own.risk
            })
    }

    /// The `directory_publication` row (pushes as JSON without their kind byte).
    pub fn row(&self) -> Row {
        let d = self.digests();
        let payload = |v: DirectoryView| serde_json::to_value(self.push(v)).unwrap_or(Value::Null);
        let row = json!({
            "generation": self.meta.generation,
            "published_us": self.meta.published_us,
            "reason": serde_json::to_value(self.meta.reason).unwrap_or(Value::Null),
            "actor_user_id": self.meta.actor_user_id,
            "ledger_hwm": self.meta.ledger_hwm,
            "account_count": self.account_count(),
            "base_generation": self.meta.base_generation,
            "effective_days": self.meta.effective_days,
            "digest_auth": d.auth,
            "digest_trading": d.trading,
            "digest_funding": d.funding,
            "payload_auth": payload(DirectoryView::Auth),
            "payload_trading": payload(DirectoryView::Trading),
            "payload_funding": payload(DirectoryView::Funding),
        });
        match row {
            Value::Object(m) => m,
            _ => Row::new(),
        }
    }

    /// The `directory.published` event.
    pub fn event(&self) -> DirectoryPublishedEvent {
        DirectoryPublishedEvent {
            generation: self.meta.generation,
            reason: self.meta.reason,
            published_us: self.meta.published_us,
            account_count: self.account_count(),
        }
    }

    /// What the audit row says about it.
    pub fn summary(&self) -> Value {
        json!({
            "generation": self.meta.generation,
            "reason": self.meta.reason,
            "account_count": self.account_count(),
            "funding_count": self.funding.len(),
            "digests": self.digests(),
            "effective_days": self.meta.effective_days,
        })
    }
}

/// The `auth` entry of an account: status, password hash, DMA settings (stored DMA settings
/// that do not read as such are left out, so DMA login is unavailable for that account).
pub fn auth_entry(a: &Account) -> AuthEntry {
    let dma = a
        .dma
        .as_ref()
        .and_then(|v| serde_json::from_value::<DmaSettings>(v.clone()).ok());
    AuthEntry {
        full_account: a.full_account,
        status: a.status,
        password_hash: a.password_hash.clone(),
        dma,
    }
}

/// The `trading` entry of an account on risk day `day`: status, markets, name, the risk settings
/// of the day (without `tasks`, which [`full_views_with`] adds).
pub fn trading_entry(a: &Account, day: Option<RiskDay>) -> TradingEntry {
    TradingEntry {
        full_account: a.full_account,
        status: a.status,
        markets: a.markets.clone(),
        name: (!a.name.is_empty()).then(|| a.name.clone()),
        risk: published_settings(a, day),
        tasks: Vec::new(),
    }
}

/// Every account as it is now on risk day `day` (an emergency suspension not yet in the
/// database included).
pub fn full_views(state: &State, day: Option<RiskDay>) -> (Vec<AuthEntry>, Vec<TradingEntry>) {
    state
        .accounts()
        .map(|a| {
            let a = state.effective_account(a);
            (auth_entry(&a), trading_entry(&a, day))
        })
        .unzip()
}

/// Every account as it is now on risk day `day`, with the `tasks` of `tasks` at `now_us` (none
/// without).
pub fn full_views_with(
    state: &State,
    day: Option<RiskDay>,
    tasks: Option<&TaskPublish>,
    now_us: i64,
) -> (Vec<AuthEntry>, Vec<TradingEntry>) {
    let (auth, mut trading) = full_views(state, day);
    if let Some(t) = tasks {
        let mut entries = t.entries(state, now_us);
        for e in &mut trading {
            if let Some(list) = entries.remove(&e.full_account) {
                e.tasks = list;
            }
        }
    }
    (auth, trading)
}

/// The `trading` view of `base` with the `risk` of every account replaced by its settings of the
/// current risk day and its `tasks` by those of `tasks` at `now_us` (none without), and the
/// accounts whose `risk` or `tasks` changed; `None` when none did. Accounts `base` does not carry
/// wait for the next full publication.
pub fn patched_trading(
    base: &Publication,
    state: &State,
    tasks: Option<&TaskPublish>,
    now_us: i64,
) -> Option<(Vec<TradingEntry>, Vec<FullAccount>)> {
    let day = state.risk_day();
    let mut lists = tasks.map(|t| t.entries(state, now_us)).unwrap_or_default();
    let mut changed = Vec::new();
    let trading = base
        .trading
        .values()
        .map(|e| {
            let task_list = lists.remove(&e.full_account).unwrap_or_default();
            let risk = match state.account(&e.full_account).map(|a| state.effective_account(a)) {
                Some(a) => published_settings(&a, day),
                None => e.risk.clone(),
            };
            if risk == e.risk && task_list == e.tasks {
                return e.clone();
            }
            changed.push(e.full_account);
            TradingEntry {
                risk,
                tasks: task_list,
                ..e.clone()
            }
        })
        .collect();
    (!changed.is_empty()).then_some((trading, changed))
}

/// [`patched_trading`] without tasks: the `risk` of every account replaced, no `tasks`.
pub fn risk_trading(base: &Publication, state: &State) -> Option<(Vec<TradingEntry>, Vec<FullAccount>)> {
    patched_trading(base, state, None, 0)
}

/// A status that takes effect at once: any status other than `active` (suspended, closed);
/// back to `active` waits for the next full publication.
fn tighter(published: AccountStatus, current: AccountStatus) -> AccountStatus {
    if current == AccountStatus::Active {
        published
    } else {
        current
    }
}

/// The views of `base` with the changes of the state that take effect at once; `None` when
/// there is none.
pub fn tightened_views(base: &Publication, state: &State) -> Option<(Vec<AuthEntry>, Vec<TradingEntry>)> {
    let mut changed = false;
    let auth: Vec<AuthEntry> = base
        .auth
        .values()
        .map(|e| {
            let Some(a) = state.account(&e.full_account).map(|a| state.effective_account(a)) else {
                return e.clone();
            };
            let mut next = e.clone();
            next.status = tighter(e.status, a.status);
            if a.password_hash != e.password_hash {
                next.password_hash = a.password_hash.clone();
            }
            changed |= next != *e;
            next
        })
        .collect();
    let trading: Vec<TradingEntry> = base
        .trading
        .values()
        .map(|e| {
            let Some(a) = state.account(&e.full_account).map(|a| state.effective_account(a)) else {
                return e.clone();
            };
            let mut next = e.clone();
            next.status = tighter(e.status, a.status);
            next.markets.retain(|m| a.markets.contains(m));
            changed |= next != *e;
            next
        })
        .collect();
    changed.then_some((auth, trading))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::market::Market;

    pub(crate) fn account(full: &str, status: AccountStatus, markets: &[Market], hash: &str) -> Account {
        let full: FullAccount = full.parse().unwrap();
        Account {
            full_account: full,
            fund_code: full.fund_str().to_string(),
            seq: full.account_number(),
            name: format!("client {full}"),
            status,
            markets: markets.to_vec(),
            password_hash: Some(hash.to_string()),
            must_change_password: false,
            dma: None,
            risk: None,
            created_us: 1,
            created_by: None,
            updated_us: 1,
            closed_us: None,
            version: 1,
        }
    }

    fn meta(generation: u64, reason: PublishReason) -> PublicationMeta {
        PublicationMeta {
            generation,
            published_us: 1_762_300_800_000_000,
            reason,
            base_generation: None,
            actor_user_id: None,
            ledger_hwm: 0,
            effective_days: BTreeMap::from([("cna".to_string(), 20261104)]),
        }
    }

    fn state(accounts: Vec<Account>) -> State {
        State::from_parts(vec![], vec![], vec![], accounts, vec![], 10)
    }

    fn publish(s: &State, generation: u64) -> Publication {
        let (auth, trading) = full_views(s, None);
        Publication::build(meta(generation, PublishReason::Scheduled), auth, trading, vec![]).unwrap()
    }

    #[test]
    fn views_rows_and_digests_are_stable() {
        let s = state(vec![
            account("B0010000002", AccountStatus::Active, &[Market::Fx], "h2"),
            account("B0010000001", AccountStatus::Closed, &[Market::CnA], "h1"),
        ]);
        let p = publish(&s, 9);
        assert_eq!(p.account_count(), 2, "closed accounts are published too");
        assert_eq!(p.push(DirectoryView::Auth).manifest.count, 2);
        assert_eq!(p.push(DirectoryView::Funding).manifest.count, 0);
        assert_eq!(p.payload(DirectoryView::Trading)[0], 0x06);
        // The same state publishes the same digests, whatever the generation or time.
        let again = Publication::build(
            meta(10, PublishReason::Manual),
            full_views(&s, None).0,
            full_views(&s, None).1,
            vec![],
        )
        .unwrap();
        assert_eq!(again.digests(), p.digests());
        assert_eq!(
            p.digests().funding,
            "sha256:4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945",
            "an empty funding view"
        );
        // The row passes the table catalog and reads back.
        let row = p.row();
        kunlun_system_schema::table(T_PUBLICATION)
            .unwrap()
            .check_row(kunlun_system_schema::RowOp::Insert, &row)
            .unwrap();
        assert_eq!(row["reason"], "scheduled");
        let stored = PublicationRow {
            generation: 9,
            published_us: p.published_us(),
            reason: PublishReason::Scheduled,
            actor_user_id: None,
            ledger_hwm: 0,
            account_count: 2,
            digests: p.digests(),
            base_generation: None,
            pending_replay: false,
        };
        let pushes: Vec<DirectoryPush> = ["payload_funding", "payload_auth", "payload_trading"]
            .iter()
            .map(|k| serde_json::from_value(row[*k].clone()).unwrap())
            .collect();
        assert_eq!(Publication::from_stored(&stored, pushes.clone()).unwrap(), p);
        let mut wrong = stored.clone();
        wrong.digests.auth = "sha256:00".into();
        assert!(Publication::from_stored(&wrong, pushes.clone()).is_err());
        assert!(Publication::from_stored(&stored, pushes[..2].to_vec()).is_err());
        let a = s.account(&"B0010000002".parse().unwrap()).unwrap();
        assert!(p.carries(a, None));
        assert_eq!(trading_entry(a, None).name.as_deref(), Some("client B0010000002"));
    }

    #[test]
    fn security_publications_carry_only_what_takes_effect_at_once() {
        let fx_cna = [Market::Fx, Market::CnA];
        let base_state = state(vec![
            account("B0010000001", AccountStatus::Active, &fx_cna, "h1"),
            account("B0010000002", AccountStatus::Suspended, &fx_cna, "h2"),
            account("B0010000003", AccountStatus::Active, &fx_cna, "h3"),
        ]);
        let base = publish(&base_state, 4);
        assert!(tightened_views(&base, &base_state).is_none(), "nothing changed");
        let mut now = vec![
            // Suspended and renamed: the suspension goes out, the name waits.
            Account {
                name: "renamed".into(),
                ..account("B0010000001", AccountStatus::Suspended, &fx_cna, "h1")
            },
            // Back to active: waits.
            account("B0010000002", AccountStatus::Active, &fx_cna, "h2"),
            // A new password and FX dropped, but A-shares added later: the hash goes out, FX is
            // removed, nothing is added.
            account("B0010000003", AccountStatus::Active, &[Market::CnA], "h3-new"),
        ];
        // An account created after the publication waits for the next full one.
        now.push(account("B0010000004", AccountStatus::Active, &fx_cna, "h4"));
        let s = state(now);
        let (auth, trading) = tightened_views(&base, &s).unwrap();
        assert_eq!(auth.len(), 3);
        assert_eq!(
            (auth[0].status, auth[1].status, auth[2].password_hash.as_deref()),
            (AccountStatus::Suspended, AccountStatus::Suspended, Some("h3-new"))
        );
        assert_eq!(trading[0].name.as_deref(), Some("client B0010000001"));
        assert_eq!(trading[2].markets, vec![Market::CnA]);
        // Widening alone takes effect only with the next full publication.
        let widened = state(vec![
            account("B0010000001", AccountStatus::Active, &fx_cna, "h1"),
            account("B0010000002", AccountStatus::Suspended, &fx_cna, "h2"),
            account("B0010000003", AccountStatus::Active, &fx_cna, "h3"),
        ]);
        let narrow = Publication::build(
            meta(5, PublishReason::Security),
            full_views(&widened, None).0,
            full_views(&widened, None)
                .1
                .into_iter()
                .map(|mut t| {
                    t.markets = vec![Market::CnA];
                    t
                })
                .collect(),
            vec![],
        )
        .unwrap();
        assert!(tightened_views(&narrow, &widened).is_none());
        assert!(!narrow.is_full());
    }
}
