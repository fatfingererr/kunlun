//! Directory snapshots: what kunlun-system publishes about accounts and pending transfers to the
//! services that need them (K25 dispatch, K7 account, K26 position).
//!
//! # Views
//!
//! A publication is a full snapshot in three views; each consumer receives only its own.
//!
//! | View | Consumer | Link | Entries (key order) |
//! |---|---|---|---|
//! | `auth` | kunlun-dispatch | K25 | [`AuthEntry`] by `full_account`: status, password hash, DMA settings |
//! | `trading` | kunlun-account | K7 | [`TradingEntry`] by `full_account`: status, markets, name, risk settings, tasks |
//! | `funding` | kunlun-position | K26 | [`FundingTransfer`] by `txn_seq`: every published transfer the position service has not answered yet (cumulative) |
//!
//! # Generation and manifest
//!
//! All three views of one publication share a `generation`; generations only grow, also across
//! emergency publications. Each pushed view carries a [`Manifest`]: the entry `schema`
//! ([`DIRECTORY_SCHEMA`]), `generation`, `published_us`, the [`PublishReason`] (`scheduled`,
//! `catch_up`, `manual`, `security`, `emergency`, `risk`, `task`), `base_generation` (an
//! emergency publication is the last publication plus the suspension), `ledger_hwm` (newest
//! ledger event included), `effective_days` (per market, the trading day the funding takes
//! effect), `view`, `count` and `digest`. A `risk` or `task` publication pushes only the
//! `trading` view.
//!
//! # Digest
//!
//! `sha256:` followed by the lowercase hex SHA-256 of the view's entries as a JSON array in key
//! order, written canonically: no whitespace, object keys in ascending byte order, absent
//! optional fields left out ([`canonical_json`]). Both sides compute it from the typed entries of
//! the manifest's `schema`.
//!
//! # Messages on the system channel (`127.0.0.1:7777`, label `system`)
//!
//! | First byte | Constant | Direction | Content | Answer |
//! |---|---|---|---|---|
//! | `0x03` | `KIND_PREFIX_SUBSCRIBE` | consumer → system | [`SubscribeDirectory`] (`{"action":"subscribe_directory",…}`) | [`SubscribeAnswer`] through ProcessReply; the current publication of each view follows as a push |
//! | `0x06` | `KIND_PREFIX_DIRECTORY_PUSH` | system → consumer | [`DirectoryPush`]: manifest and entries of one view | — |
//! | `0x07` | `KIND_PREFIX_DIRECTORY_ACK` | consumer → system | [`DirectoryAck`]: applied, rejected or stale; the position service adds `txn_results` | envelope ack only |
//!
//! A consumer subscribes after every connection (like `subscribe_control`), naming the
//! generation and digest it last applied; kunlun-system pushes the current publication when it
//! differs and re-pushes an unacknowledged one every `resend_unacked_ms`. A consumer applies a
//! push only when its generation is newer than the last applied one, keeps the applied push as
//! its last-applied file, and acknowledges every push (a repeated push of the applied generation
//! is acknowledged as `applied` again; an older one as `stale`).
//!
//! [`consumer`] is that consumer side, shared by the three services.

pub mod consumer;

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::account_id::FullAccount;
use crate::customer::{AccountStatus, ClientRecord, DmaSettings};
use crate::manager::check;
use crate::manager::model::{Asset, AssetKind, PartialPolicy, TransferKind};
use crate::market::Market;
use crate::risk::RiskSettings;
use crate::system_redundant_client::{KIND_PREFIX_DIRECTORY_ACK, KIND_PREFIX_DIRECTORY_PUSH};
use crate::task::TaskEntry;

/// Entry schema of the views; raised when an entry type changes shape.
pub const DIRECTORY_SCHEMA: u32 = 1;
/// Prefix of a view digest.
pub const DIGEST_PREFIX: &str = "sha256:";
/// Recall shortfall: the account's cash minus what its open buy orders hold is less than requested.
pub const RECALL_INSUFFICIENT_CASH: &str = "insufficient_recallable_cash";
/// Recall shortfall: the account's long position minus its open sell orders is less than requested.
pub const RECALL_INSUFFICIENT_QTY: &str = "insufficient_sellable_qty";
/// Recall shortfall caused by open orders.
pub const RECALL_OPEN_ORDERS: &str = "open_orders";

/// One of the three views.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectoryView {
    /// Login data for kunlun-dispatch.
    Auth,
    /// Order-gate data for kunlun-account.
    Trading,
    /// Pending transfers for kunlun-position.
    Funding,
}

impl DirectoryView {
    /// Every view.
    pub const ALL: [DirectoryView; 3] = [DirectoryView::Auth, DirectoryView::Trading, DirectoryView::Funding];

    /// Text form, as on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            DirectoryView::Auth => "auth",
            DirectoryView::Trading => "trading",
            DirectoryView::Funding => "funding",
        }
    }

    /// The consumer service of the view.
    pub const fn consumer(self) -> &'static str {
        match self {
            DirectoryView::Auth => "kunlun-dispatch",
            DirectoryView::Trading => "kunlun-account",
            DirectoryView::Funding => "kunlun-position",
        }
    }
}

/// Why a publication was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublishReason {
    /// The daily schedule (08:00 Asia/Shanghai).
    Scheduled,
    /// A scheduled publication made late: at start or after the data service came back.
    CatchUp,
    /// An admin published at once.
    Manual,
    /// A change that takes effect at once: an account suspended, a password reset, market
    /// permissions narrowed.
    Security,
    /// An account suspended through the emergency channel while the data service was down: the
    /// last publication plus the suspension, nothing else.
    Emergency,
    /// Risk settings changed during the day (a `risk.*` write, or an intraday funding adjustment
    /// of the baseline cash): only the `trading` view goes out, and it is the previous `trading`
    /// view with only the `risk` field of the changed accounts replaced ([`TradingEntry::risk`]);
    /// `auth` and `funding` are not pushed. Changes within about a second go out together.
    Risk,
    /// Tasks changed (a `task.*` write, a daily evaluation, or assignments removed with a closed
    /// account or fund): like [`PublishReason::Risk`], only the `trading` view goes out, the
    /// previous one with only the `tasks` field of the changed accounts replaced
    /// ([`TradingEntry::tasks`]). Changes within about a second go out together.
    Task,
}

/// Digests of the three views of one publication.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ViewDigests {
    /// `auth` view.
    pub auth: String,
    /// `trading` view.
    pub trading: String,
    /// `funding` view.
    pub funding: String,
}

impl ViewDigests {
    /// Digest of `view`.
    pub fn get(&self, view: DirectoryView) -> &str {
        match view {
            DirectoryView::Auth => &self.auth,
            DirectoryView::Trading => &self.trading,
            DirectoryView::Funding => &self.funding,
        }
    }
}

/// Header of one pushed view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// Entry schema ([`DIRECTORY_SCHEMA`]).
    pub schema: u32,
    /// Generation of the publication.
    pub generation: u64,
    /// Publication time.
    pub published_us: i64,
    /// Why it was published.
    pub reason: PublishReason,
    /// For an emergency publication: the publication it was built on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_generation: Option<u64>,
    /// Newest ledger event included.
    #[serde(default)]
    pub ledger_hwm: u64,
    /// Per market (`fx`, `cna`): the trading day the funding takes effect.
    #[serde(default)]
    pub effective_days: BTreeMap<String, u32>,
    /// The view.
    pub view: DirectoryView,
    /// Number of entries.
    pub count: u64,
    /// Digest of the entries.
    pub digest: String,
}

/// One account in the `auth` view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthEntry {
    /// Account.
    pub full_account: FullAccount,
    /// Status; only `active` accounts may log in.
    pub status: AccountStatus,
    /// Argon2 PHC hash; password login is unavailable without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_hash: Option<String>,
    /// DMA settings; DMA login is unavailable without them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dma: Option<DmaSettings>,
}

impl AuthEntry {
    /// The client record dispatch's login checks read.
    pub fn to_client_record(&self) -> ClientRecord {
        ClientRecord {
            full_account: self.full_account,
            status: self.status,
            markets: Vec::new(),
            password_hash: self.password_hash.clone(),
            dma: self.dma.clone(),
            name: None,
        }
    }
}

/// One account in the `trading` view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TradingEntry {
    /// Account.
    pub full_account: FullAccount,
    /// Status; only `active` accounts may trade.
    pub status: AccountStatus,
    /// Markets the account may trade.
    #[serde(default)]
    pub markets: Vec<Market>,
    /// Display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The account's risk settings of the current risk day ([`RiskSettings`]); absent (or `null`)
    /// when every limit and level is the default. Part of the digest like every other field;
    /// the account service checks the settings of each account on its own, so settings it cannot
    /// apply never refuse the view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<RiskSettings>,
    /// The account's assignments of tasks ([`TaskEntry`]): every one `in_progress` and the ones
    /// final for a few days; left out when there is none, so a view without tasks has the digest
    /// it had before tasks existed. Part of the digest like every other field; the account
    /// service checks the tasks of each account on its own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<TaskEntry>,
}

impl TradingEntry {
    /// The client record the account service's order gate reads.
    pub fn to_client_record(&self) -> ClientRecord {
        ClientRecord {
            full_account: self.full_account,
            status: self.status,
            markets: self.markets.clone(),
            password_hash: None,
            dma: None,
            name: self.name.clone(),
        }
    }
}

/// One cost batch of shares moving with an allocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FundingLot {
    /// Bank batch.
    pub batch_id: String,
    /// Position of the lot in the transfer, from 1; the position service opens it as
    /// `XFER-{txn_uid}-{n}`.
    pub n: u32,
    /// Shares.
    pub qty: i64,
    /// Cost price per share.
    pub px: String,
    /// Fee of these shares.
    pub fee: String,
    /// Tax of these shares.
    pub tax: String,
    /// Acquisition day (`YYYYMMDD`).
    pub origin_day: u32,
}

/// One transfer in the `funding` view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FundingTransfer {
    /// Transaction (ULID); the position service applies each one once.
    pub txn_uid: String,
    /// Transaction number; the key order of the view.
    pub txn_seq: u64,
    /// `allocate` or `recall`.
    pub kind: TransferKind,
    /// Account.
    pub full_account: FullAccount,
    /// Asset.
    #[serde(flatten)]
    pub asset: Asset,
    /// Cash in minor units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount_minor: Option<i64>,
    /// Shares.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qty: Option<i64>,
    /// Recall: take back everything recallable.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub zeroing: bool,
    /// Recall: what to do when the account holds less.
    #[serde(default)]
    pub partial_policy: PartialPolicy,
    /// Allocation of shares: the cost batches, adding up to `qty`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lots: Vec<FundingLot>,
    /// Request time.
    pub requested_us: i64,
    /// First publication that carried the transfer.
    pub first_generation: u64,
    /// Transfer of shares: the cost basis, a price per share in the trading currency without fee
    /// or tax (decimal string above 0 with at most four decimal places). An allocation opens the
    /// account's lots at it; a recall closes the account's lots first-in first-out at it. Absent
    /// for cash and for a transfer requested without one, which moves at the cost of the lots
    /// (`lots` of an allocation, the account's own lots of a recall). Left out of the JSON, and so
    /// of the digest, when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_basis: Option<String>,
}

impl FundingTransfer {
    /// Checks the kind, the asset, the quantity, the lots and the cost basis (only for shares).
    pub fn validate(&self) -> Result<(), String> {
        check::check_ulid("txn_uid", &self.txn_uid)?;
        if !matches!(self.kind, TransferKind::Allocate | TransferKind::Recall) {
            return Err(format!(
                "funding transfer {} has kind {:?}; only allocate and recall are published",
                self.txn_uid, self.kind
            ));
        }
        self.asset.validate()?;
        if self.zeroing && self.kind != TransferKind::Recall {
            return Err(format!(
                "funding transfer {}: only a recall may be zeroing",
                self.txn_uid
            ));
        }
        self.asset.check_quantity(self.amount_minor, self.qty, self.zeroing)?;
        let stock_allocation = self.kind == TransferKind::Allocate && self.asset.kind() == AssetKind::Stock;
        if stock_allocation {
            let sum: i64 = self.lots.iter().map(|l| l.qty).sum();
            if self.lots.iter().any(|l| l.qty <= 0) || Some(sum) != self.qty {
                return Err(format!(
                    "funding transfer {}: lots must be positive and add up to qty",
                    self.txn_uid
                ));
            }
            for l in &self.lots {
                check::check_decimal("lot.px", &l.px)?;
                check::check_decimal("lot.fee", &l.fee)?;
                check::check_decimal("lot.tax", &l.tax)?;
                check::check_day("lot.origin_day", l.origin_day)?;
            }
        } else if !self.lots.is_empty() {
            return Err(format!(
                "funding transfer {}: only an allocation of shares carries lots",
                self.txn_uid
            ));
        }
        if let Some(basis) = &self.cost_basis {
            if self.asset.kind() != AssetKind::Stock {
                return Err(format!(
                    "funding transfer {}: only a transfer of shares carries a cost basis",
                    self.txn_uid
                ));
            }
            check::check_cost_basis("cost_basis", basis)
                .map_err(|e| format!("funding transfer {}: {e}", self.txn_uid))?;
        }
        Ok(())
    }
}

/// The entries of one view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewData {
    /// `auth` entries.
    Auth(Vec<AuthEntry>),
    /// `trading` entries.
    Trading(Vec<TradingEntry>),
    /// `funding` entries.
    Funding(Vec<FundingTransfer>),
}

impl ViewData {
    /// The view.
    pub const fn view(&self) -> DirectoryView {
        match self {
            ViewData::Auth(_) => DirectoryView::Auth,
            ViewData::Trading(_) => DirectoryView::Trading,
            ViewData::Funding(_) => DirectoryView::Funding,
        }
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        match self {
            ViewData::Auth(v) => v.len(),
            ViewData::Trading(v) => v.len(),
            ViewData::Funding(v) => v.len(),
        }
    }

    /// Whether the view has no entries.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Puts the entries in key order.
    pub fn sort(&mut self) {
        match self {
            ViewData::Auth(v) => v.sort_by_key(|e| e.full_account),
            ViewData::Trading(v) => v.sort_by_key(|e| e.full_account),
            ViewData::Funding(v) => v.sort_by_key(|e| e.txn_seq),
        }
    }

    /// Digest of the entries (see the module documentation).
    pub fn digest(&self) -> Result<String, serde_json::Error> {
        let value = match self {
            ViewData::Auth(v) => serde_json::to_value(v)?,
            ViewData::Trading(v) => serde_json::to_value(v)?,
            ViewData::Funding(v) => serde_json::to_value(v)?,
        };
        Ok(digest_of(&value))
    }

    /// Checks that the keys ascend strictly and every entry is valid.
    pub fn validate(&self) -> Result<(), String> {
        fn ascending<K: Ord + std::fmt::Debug>(keys: impl Iterator<Item = K>) -> Result<(), String> {
            let keys: Vec<K> = keys.collect();
            match keys.windows(2).find(|w| w[0] >= w[1]) {
                Some(w) => Err(format!("entries are not in strictly ascending key order at {:?}", w[1])),
                None => Ok(()),
            }
        }
        match self {
            ViewData::Auth(v) => ascending(v.iter().map(|e| e.full_account)),
            ViewData::Trading(v) => ascending(v.iter().map(|e| e.full_account)),
            ViewData::Funding(v) => {
                ascending(v.iter().map(|e| e.txn_seq))?;
                let uids: BTreeSet<&str> = v.iter().map(|e| e.txn_uid.as_str()).collect();
                if uids.len() != v.len() {
                    return Err("funding entries repeat a txn_uid".into());
                }
                v.iter().try_for_each(FundingTransfer::validate)
            }
        }
    }
}

/// Why a directory message cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DirectoryError {
    /// No bytes.
    #[error("empty payload")]
    Empty,
    /// The first byte is not the expected kind.
    #[error("payload kind {0:#04x} is not the expected directory kind")]
    Kind(u8),
    /// The body is not the expected JSON.
    #[error("payload is not a directory message: {0}")]
    Json(String),
    /// The message decoded but breaks a rule (unknown schema, wrong count or digest, order).
    #[error("invalid directory message: {0}")]
    Invalid(String),
}

fn split_kind(payload: &[u8], kind: u8) -> Result<&[u8], DirectoryError> {
    let (&first, body) = payload.split_first().ok_or(DirectoryError::Empty)?;
    if first != kind {
        return Err(DirectoryError::Kind(first));
    }
    Ok(body)
}

fn with_kind<T: Serialize>(kind: u8, msg: &T) -> Result<Vec<u8>, serde_json::Error> {
    let mut out = Vec::with_capacity(256);
    out.push(kind);
    serde_json::to_writer(&mut out, msg)?;
    Ok(out)
}

/// One pushed view (`0x06`).
///
/// ```json
/// { "manifest": { "schema": 1, "generation": 9, "published_us": 1762300800000000, "reason": "scheduled",
///                 "ledger_hwm": 15, "effective_days": { "cna": 20261105 }, "view": "trading",
///                 "count": 1, "digest": "sha256:…" },
///   "data": { "trading": [ { "full_account": "B0010000001", "status": "active", "markets": ["cna"] } ] } }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryPush {
    /// Header.
    pub manifest: Manifest,
    /// Entries.
    pub data: ViewData,
}

/// What a publication says besides its entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicationHeader {
    /// Generation.
    pub generation: u64,
    /// Publication time.
    pub published_us: i64,
    /// Why it was published.
    pub reason: PublishReason,
    /// For an emergency publication: the publication it was built on.
    pub base_generation: Option<u64>,
    /// Newest ledger event included.
    pub ledger_hwm: u64,
    /// Per market: the trading day the funding takes effect.
    pub effective_days: BTreeMap<String, u32>,
}

impl DirectoryPush {
    /// A push of `data` under `header`: the entries are sorted, and `view`, `count` and `digest`
    /// are filled in.
    pub fn build(header: PublicationHeader, mut data: ViewData) -> Result<Self, serde_json::Error> {
        data.sort();
        let manifest = Manifest {
            schema: DIRECTORY_SCHEMA,
            generation: header.generation,
            published_us: header.published_us,
            reason: header.reason,
            base_generation: header.base_generation,
            ledger_hwm: header.ledger_hwm,
            effective_days: header.effective_days,
            view: data.view(),
            count: data.len() as u64,
            digest: data.digest()?,
        };
        Ok(Self { manifest, data })
    }

    /// Checks the schema, that the manifest matches the entries (view, count, digest), the key
    /// order and every entry.
    pub fn validate(&self) -> Result<(), String> {
        let m = &self.manifest;
        if m.schema != DIRECTORY_SCHEMA {
            return Err(format!("schema {} is not {DIRECTORY_SCHEMA}", m.schema));
        }
        if m.generation == 0 {
            return Err("generation must be greater than 0".into());
        }
        if m.view != self.data.view() {
            return Err(format!(
                "manifest view {} carries {} entries",
                m.view.as_str(),
                self.data.view().as_str()
            ));
        }
        if m.count != self.data.len() as u64 {
            return Err(format!("manifest count {} but {} entries", m.count, self.data.len()));
        }
        if (m.reason == PublishReason::Emergency) != m.base_generation.is_some() {
            return Err("base_generation is set exactly for an emergency publication".into());
        }
        self.data.validate()?;
        let digest = self.data.digest().map_err(|e| e.to_string())?;
        if digest != m.digest {
            return Err(format!("digest {} does not match the entries ({digest})", m.digest));
        }
        Ok(())
    }

    /// Push payload: `[0x06][JSON]`.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        with_kind(KIND_PREFIX_DIRECTORY_PUSH, self)
    }

    /// Decode a push payload and validate it.
    pub fn decode(payload: &[u8]) -> Result<Self, DirectoryError> {
        let body = split_kind(payload, KIND_PREFIX_DIRECTORY_PUSH)?;
        let push: Self = serde_json::from_slice(body).map_err(|e| DirectoryError::Json(e.to_string()))?;
        push.validate().map_err(DirectoryError::Invalid)?;
        Ok(push)
    }
}

/// Outcome of a push at the consumer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AckStatus {
    /// Applied (also for a repeated push of the applied generation).
    Applied,
    /// Not applied: unknown schema, wrong count or digest, invalid entries.
    Rejected,
    /// Not applied: the consumer already applied a newer generation.
    Stale,
}

/// Outcome of one funding transfer at the position service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TxnOutcome {
    /// Applied in full.
    Applied,
    /// A recall applied for less than requested.
    AppliedPartial,
    /// Not applied.
    ApplyRejected,
}

/// A lot the position service moved back to the bank with a recall.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultLot {
    /// The position lot: `XFER-{txn_uid}-{n}` for shares that came from the bank, otherwise
    /// the opening execution.
    pub open_exec_id: String,
    /// Bank batch the shares came from, when they came from the bank.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    /// Shares.
    pub qty: i64,
    /// Cost price per share.
    pub px: String,
    /// Fee of these shares.
    pub fee: String,
    /// Tax of these shares.
    pub tax: String,
    /// Day the lot was opened (`YYYYMMDD`).
    pub open_day: u32,
}

/// The position service's answer about one funding transfer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TxnResult {
    /// Transaction.
    pub txn_uid: String,
    /// Outcome.
    pub outcome: TxnOutcome,
    /// Cash that took effect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_amount_minor: Option<i64>,
    /// Shares that took effect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_qty: Option<i64>,
    /// Cash cut from the request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut_amount_minor: Option<i64>,
    /// Shares cut from the request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut_qty: Option<i64>,
    /// Why less or nothing took effect ([`RECALL_INSUFFICIENT_CASH`], [`RECALL_INSUFFICIENT_QTY`],
    /// [`RECALL_OPEN_ORDERS`], or another reason).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
    /// Recall of shares: the lots moved back, adding up to `applied_qty`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lots: Vec<ResultLot>,
}

/// A consumer's acknowledgment of one push (`0x07`).
///
/// ```json
/// { "generation": 9, "view": "funding", "consumer": "kunlun-position", "status": "applied",
///   "digest": "sha256:…", "txn_results": [ { "txn_uid": "01JD…", "outcome": "applied", "applied_amount_minor": 200000000 } ] }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryAck {
    /// Generation of the push.
    pub generation: u64,
    /// View of the push.
    pub view: DirectoryView,
    /// Consumer service.
    pub consumer: String,
    /// Outcome.
    pub status: AckStatus,
    /// Digest the consumer computed from the entries it received.
    #[serde(default)]
    pub digest: String,
    /// Why a push was rejected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// `funding` only: the outcome of every transfer the position service answered with this push.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub txn_results: Vec<TxnResult>,
}

impl DirectoryAck {
    /// Checks the consumer name and that only an applied `funding` push carries transfer results.
    pub fn validate(&self) -> Result<(), String> {
        check::check_text("consumer", &self.consumer, 32, false)?;
        if !self.txn_results.is_empty() && (self.view != DirectoryView::Funding || self.status != AckStatus::Applied) {
            return Err("only an applied funding push carries txn_results".into());
        }
        for r in &self.txn_results {
            check::check_ulid("txn_uid", &r.txn_uid)?;
        }
        Ok(())
    }

    /// JSON body (sent with `SystemClient::send_directory_ack`, which adds the kind byte).
    pub fn to_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    /// Decode a JSON body and validate it.
    pub fn from_json(body: &[u8]) -> Result<Self, DirectoryError> {
        if body.is_empty() {
            return Err(DirectoryError::Empty);
        }
        let ack: Self = serde_json::from_slice(body).map_err(|e| DirectoryError::Json(e.to_string()))?;
        ack.validate().map_err(DirectoryError::Invalid)?;
        Ok(ack)
    }

    /// Payload with its kind byte: `[0x07][JSON]`.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        with_kind(KIND_PREFIX_DIRECTORY_ACK, self)
    }

    /// Decode a payload with its kind byte.
    pub fn decode(payload: &[u8]) -> Result<Self, DirectoryError> {
        Self::from_json(split_kind(payload, KIND_PREFIX_DIRECTORY_ACK)?)
    }
}

/// The `action` of a directory subscription.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubscribeAction {
    /// Subscribe to directory pushes.
    SubscribeDirectory,
}

/// What a consumer last applied of one view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedView {
    /// View.
    pub view: DirectoryView,
    /// Generation.
    pub generation: u64,
    /// Digest.
    pub digest: String,
}

/// A directory subscription (`0x03`, sent with `SystemClient::subscribe`).
///
/// ```json
/// { "action": "subscribe_directory", "service": "kunlun-dispatch", "views": ["auth"],
///   "applied": [ { "view": "auth", "generation": 9, "digest": "sha256:…" } ] }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscribeDirectory {
    /// Always `subscribe_directory`.
    pub action: SubscribeAction,
    /// Subscribing service.
    pub service: String,
    /// Views wanted.
    pub views: Vec<DirectoryView>,
    /// What the service last applied (from its last-applied files).
    #[serde(default)]
    pub applied: Vec<AppliedView>,
}

impl SubscribeDirectory {
    /// Subscription of `service` to `views`.
    pub fn new(service: impl Into<String>, views: Vec<DirectoryView>, applied: Vec<AppliedView>) -> Self {
        Self {
            action: SubscribeAction::SubscribeDirectory,
            service: service.into(),
            views,
            applied,
        }
    }

    /// Checks the service name and that the views are distinct and non-empty.
    pub fn validate(&self) -> Result<(), String> {
        check::check_text("service", &self.service, 32, false)?;
        let distinct: BTreeSet<DirectoryView> = self.views.iter().copied().collect();
        if distinct.is_empty() || distinct.len() != self.views.len() {
            return Err("views must be distinct and not empty".into());
        }
        Ok(())
    }

    /// JSON body.
    pub fn to_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    /// Decode a JSON body and validate it.
    pub fn from_json(body: &[u8]) -> Result<Self, DirectoryError> {
        let sub: Self = serde_json::from_slice(body).map_err(|e| DirectoryError::Json(e.to_string()))?;
        sub.validate().map_err(DirectoryError::Invalid)?;
        Ok(sub)
    }
}

/// kunlun-system's answer to a subscription (`{"ok":true,…}` or `{"ok":false,"error":"…"}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscribeAnswer {
    /// Whether the subscription was accepted.
    pub ok: bool,
    /// Why not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Newest generation; `null` before the first publication.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u64>,
}

/// Canonical JSON text of `v`: no whitespace, object keys in ascending byte order.
pub fn canonical_json(v: &Value) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    write_canonical(v, &mut out);
    out
}

fn write_canonical(v: &Value, out: &mut Vec<u8>) {
    match v {
        Value::Array(items) => {
            out.push(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_canonical(item, out);
            }
            out.push(b']');
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
            out.push(b'{');
            for (i, (k, item)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_scalar(&Value::String(k.clone()), out);
                out.push(b':');
                write_canonical(item, out);
            }
            out.push(b'}');
        }
        scalar => write_scalar(scalar, out),
    }
}

fn write_scalar(v: &Value, out: &mut Vec<u8>) {
    // Serializing a scalar JSON value into a vector cannot fail.
    let _ = serde_json::to_writer(&mut *out, v);
}

/// `sha256:` digest of the canonical JSON of `v`.
pub fn digest_of(v: &Value) -> String {
    let hash = Sha256::digest(canonical_json(v));
    format!("{DIGEST_PREFIX}{}", hex::encode(hash))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::position::Ccy;

    fn acct(s: &str) -> FullAccount {
        s.parse().unwrap()
    }

    fn header(generation: u64, reason: PublishReason) -> PublicationHeader {
        PublicationHeader {
            generation,
            published_us: 1_762_300_800_000_000,
            reason,
            base_generation: if reason == PublishReason::Emergency {
                Some(generation - 1)
            } else {
                None
            },
            ledger_hwm: 15,
            effective_days: BTreeMap::from([("cna".to_string(), 20261105), ("fx".to_string(), 20261105)]),
        }
    }

    fn auth() -> ViewData {
        ViewData::Auth(vec![
            AuthEntry {
                full_account: acct("B0010000002"),
                status: AccountStatus::Suspended,
                password_hash: Some("$argon2id$v=19$x".into()),
                dma: None,
            },
            AuthEntry {
                full_account: acct("B0010000001"),
                status: AccountStatus::Active,
                password_hash: Some("$argon2id$v=19$y".into()),
                dma: None,
            },
        ])
    }

    fn trading() -> ViewData {
        ViewData::Trading(vec![TradingEntry {
            full_account: acct("B0010000001"),
            status: AccountStatus::Active,
            markets: vec![Market::CnA, Market::Fx],
            name: Some("茅台账户".into()),
            risk: None,
            tasks: Vec::new(),
        }])
    }

    fn funding() -> ViewData {
        ViewData::Funding(vec![
            FundingTransfer {
                txn_uid: "01JD00000000000000000000T5".into(),
                txn_seq: 5,
                kind: TransferKind::Allocate,
                full_account: acct("B0010000001"),
                asset: Asset::stock("600519"),
                amount_minor: None,
                qty: Some(500_000),
                zeroing: false,
                partial_policy: PartialPolicy::Allow,
                lots: vec![FundingLot {
                    batch_id: "B-3".into(),
                    n: 1,
                    qty: 500_000,
                    px: "1500.00".into(),
                    fee: "0".into(),
                    tax: "0".into(),
                    origin_day: 20261030,
                }],
                requested_us: 1_762_063_260_000_000,
                first_generation: 7,
                cost_basis: Some("1500.00".into()),
            },
            FundingTransfer {
                txn_uid: "01JD00000000000000000000T4".into(),
                txn_seq: 4,
                kind: TransferKind::Allocate,
                full_account: acct("B0010000001"),
                asset: Asset::cash(Ccy::CNY),
                amount_minor: Some(200_000_000),
                qty: None,
                zeroing: false,
                partial_policy: PartialPolicy::Allow,
                lots: vec![],
                requested_us: 1_762_063_200_000_000,
                first_generation: 7,
                cost_basis: None,
            },
        ])
    }

    #[test]
    fn pushes_of_every_view_round_trip() {
        for data in [auth(), trading(), funding()] {
            let push = DirectoryPush::build(header(9, PublishReason::Scheduled), data.clone()).unwrap();
            assert_eq!(push.manifest.view, data.view());
            assert_eq!(push.manifest.count, data.len() as u64);
            assert!(push.manifest.digest.starts_with(DIGEST_PREFIX));
            assert_eq!(push.manifest.digest.len(), DIGEST_PREFIX.len() + 64);
            assert!(push.validate().is_ok(), "{:?}", push.validate());
            let bytes = push.encode().unwrap();
            assert_eq!(bytes[0], 0x06);
            assert_eq!(DirectoryPush::decode(&bytes).unwrap(), push);
        }
        // Entries are sorted by key.
        let push = DirectoryPush::build(header(9, PublishReason::Scheduled), auth()).unwrap();
        let ViewData::Auth(entries) = &push.data else {
            unreachable!()
        };
        assert_eq!(entries[0].full_account, acct("B0010000001"));
        let push = DirectoryPush::build(header(9, PublishReason::Scheduled), funding()).unwrap();
        let ViewData::Funding(entries) = &push.data else {
            unreachable!()
        };
        assert_eq!(entries[0].txn_seq, 4);
    }

    #[test]
    fn push_json_shape() {
        let push = DirectoryPush::build(header(9, PublishReason::Scheduled), trading()).unwrap();
        let v = serde_json::to_value(&push).unwrap();
        assert_eq!(v["manifest"]["view"], "trading");
        assert_eq!(v["manifest"]["reason"], "scheduled");
        assert_eq!(v["manifest"]["effective_days"]["cna"], 20261105);
        assert!(v["manifest"].get("base_generation").is_none());
        assert_eq!(v["data"]["trading"][0]["full_account"], "B0010000001");
        assert_eq!(v["data"]["trading"][0]["markets"], serde_json::json!(["cna", "fx"]));
        let push = DirectoryPush::build(header(9, PublishReason::Scheduled), funding()).unwrap();
        let v = serde_json::to_value(&push).unwrap();
        let first = &v["data"]["funding"][0];
        assert_eq!(
            (
                first["asset_kind"].as_str(),
                first["ccy"].as_str(),
                first["amount_minor"].as_i64()
            ),
            (Some("cash"), Some("CNY"), Some(200_000_000))
        );
        assert_eq!(first["partial_policy"], "allow");
    }

    #[test]
    fn emergency_publications_name_their_base() {
        let push = DirectoryPush::build(header(10, PublishReason::Emergency), auth()).unwrap();
        assert_eq!(push.manifest.base_generation, Some(9));
        assert!(push.validate().is_ok());
        let mut bad = push.clone();
        bad.manifest.base_generation = None;
        assert!(bad.validate().is_err());
        let mut bad = DirectoryPush::build(header(10, PublishReason::Manual), auth()).unwrap();
        bad.manifest.base_generation = Some(9);
        assert!(bad.validate().is_err());
    }

    #[test]
    fn manifests_must_match_their_entries() {
        let push = DirectoryPush::build(header(9, PublishReason::Scheduled), auth()).unwrap();
        let mut bad = push.clone();
        bad.manifest.count = 3;
        assert!(bad.validate().unwrap_err().contains("count"));
        let mut bad = push.clone();
        bad.manifest.digest = "sha256:00".into();
        assert!(bad.validate().unwrap_err().contains("digest"));
        let mut bad = push.clone();
        bad.manifest.view = DirectoryView::Trading;
        assert!(bad.validate().is_err());
        let mut bad = push.clone();
        bad.manifest.schema = 2;
        assert!(bad.validate().unwrap_err().contains("schema"));
        let mut bad = push.clone();
        if let ViewData::Auth(v) = &mut bad.data {
            v.reverse();
        }
        assert!(bad.validate().unwrap_err().contains("ascending"));
        let encoded = bad.encode().unwrap();
        assert!(matches!(
            DirectoryPush::decode(&encoded),
            Err(DirectoryError::Invalid(_))
        ));
        assert_eq!(DirectoryPush::decode(&[]), Err(DirectoryError::Empty));
        assert_eq!(DirectoryPush::decode(b"\x07{}"), Err(DirectoryError::Kind(0x07)));
        assert!(matches!(DirectoryPush::decode(b"\x06{"), Err(DirectoryError::Json(_))));
    }

    #[test]
    fn funding_rules() {
        let ViewData::Funding(entries) = funding() else {
            unreachable!()
        };
        let stock = entries[0].clone();
        assert!(stock.validate().is_ok());
        let mut bad = stock.clone();
        bad.lots[0].qty = 1;
        assert!(bad.validate().is_err(), "lots must add up to qty");
        let mut bad = stock.clone();
        bad.kind = TransferKind::Fund;
        assert!(bad.validate().is_err());
        let cash = entries[1].clone();
        let mut bad = cash.clone();
        bad.lots = stock.lots.clone();
        assert!(bad.validate().is_err(), "cash carries no lots");
        let mut zero = cash.clone();
        zero.kind = TransferKind::Recall;
        zero.zeroing = true;
        zero.amount_minor = None;
        assert!(zero.validate().is_ok());
        zero.kind = TransferKind::Allocate;
        assert!(zero.validate().is_err(), "only a recall may be zeroing");
        let twice = ViewData::Funding(vec![
            cash.clone(),
            FundingTransfer {
                txn_seq: 6,
                ..cash.clone()
            },
        ]);
        assert!(twice.validate().unwrap_err().contains("txn_uid"));
        // The cost basis: only for shares, above 0 with at most four decimal places; a transfer of
        // shares without one is valid (it moves at the cost of its lots).
        let mut recall = stock.clone();
        recall.kind = TransferKind::Recall;
        recall.lots.clear();
        recall.cost_basis = Some("14.0000".into());
        assert!(recall.validate().is_ok());
        assert!(FundingTransfer {
            cost_basis: None,
            ..stock.clone()
        }
        .validate()
        .is_ok());
        for bad in ["0", "-1", "12.34567", "x"] {
            let err = FundingTransfer {
                cost_basis: Some(bad.into()),
                ..stock.clone()
            }
            .validate()
            .unwrap_err();
            assert!(err.contains("cost_basis"), "{bad}: {err}");
        }
        let err = FundingTransfer {
            cost_basis: Some("1500".into()),
            ..cash
        }
        .validate()
        .unwrap_err();
        assert!(err.contains("only a transfer of shares carries a cost basis"), "{err}");
    }

    #[test]
    fn the_cost_basis_is_left_out_of_the_json_and_the_digest_when_absent() {
        let ViewData::Funding(entries) = funding() else {
            unreachable!()
        };
        let stock = &entries[0];
        let v = serde_json::to_value(stock).unwrap();
        assert_eq!(v["cost_basis"], "1500.00");
        let without = FundingTransfer {
            cost_basis: None,
            ..stock.clone()
        };
        let v = serde_json::to_value(&without).unwrap();
        assert!(v.get("cost_basis").is_none(), "{v}");
        assert_eq!(
            ViewData::Funding(vec![without.clone()]).digest().unwrap(),
            digest_of(&Value::Array(vec![v]))
        );
        assert_ne!(
            ViewData::Funding(vec![without]).digest().unwrap(),
            ViewData::Funding(vec![stock.clone()]).digest().unwrap()
        );
        // An entry from a sender without the field reads as one without a cost basis.
        let mut old = serde_json::to_value(stock).unwrap();
        old.as_object_mut().unwrap().remove("cost_basis");
        let read: FundingTransfer = serde_json::from_value(old).unwrap();
        assert_eq!(read.cost_basis, None);
    }

    #[test]
    fn digests_are_canonical() {
        // Key order and whitespace do not change the digest.
        let a: Value = serde_json::from_str(r#"[{"b":1,"a":{"y":[1,2],"x":"é"}}]"#).unwrap();
        let b: Value = serde_json::from_str(r#"[ { "a" : { "x" : "é", "y" : [1, 2] }, "b" : 1 } ]"#).unwrap();
        assert_eq!(canonical_json(&a), r#"[{"a":{"x":"é","y":[1,2]},"b":1}]"#.as_bytes());
        assert_eq!(digest_of(&a), digest_of(&b));
        assert_ne!(digest_of(&a), digest_of(&serde_json::json!([{"b": 2}])));
        // The digest of an empty view is the SHA-256 of "[]".
        let empty = ViewData::Auth(vec![]).digest().unwrap();
        assert_eq!(
            empty,
            "sha256:4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945"
        );
        // Every view digests the same entries the same way, whatever their input order.
        let mut shuffled = auth();
        shuffled.sort();
        assert_eq!(
            shuffled.digest().unwrap(),
            DirectoryPush::build(header(1, PublishReason::Manual), auth())
                .unwrap()
                .manifest
                .digest
        );
    }

    #[test]
    fn acks_round_trip() {
        let ack = DirectoryAck {
            generation: 8,
            view: DirectoryView::Funding,
            consumer: "kunlun-position".into(),
            status: AckStatus::Applied,
            digest: "sha256:ab".into(),
            detail: None,
            txn_results: vec![
                TxnResult {
                    txn_uid: "01JD00000000000000000000T6".into(),
                    outcome: TxnOutcome::Applied,
                    applied_amount_minor: Some(202_615_500),
                    applied_qty: None,
                    cut_amount_minor: None,
                    cut_qty: None,
                    reason_code: None,
                    lots: vec![],
                },
                TxnResult {
                    txn_uid: "01JD00000000000000000000T7".into(),
                    outcome: TxnOutcome::AppliedPartial,
                    applied_amount_minor: None,
                    applied_qty: Some(499_000),
                    cut_amount_minor: None,
                    cut_qty: Some(1_000),
                    reason_code: Some(RECALL_INSUFFICIENT_QTY.into()),
                    lots: vec![ResultLot {
                        open_exec_id: "XFER-01JD00000000000000000000T5-1".into(),
                        batch_id: Some("B-3".into()),
                        qty: 499_000,
                        px: "1500.00".into(),
                        fee: "0".into(),
                        tax: "0".into(),
                        open_day: 20261102,
                    }],
                },
            ],
        };
        let bytes = ack.encode().unwrap();
        assert_eq!(bytes[0], 0x07);
        assert_eq!(DirectoryAck::decode(&bytes).unwrap(), ack);
        assert_eq!(DirectoryAck::from_json(&ack.to_json().unwrap()).unwrap(), ack);
        let text = String::from_utf8(ack.to_json().unwrap()).unwrap();
        assert!(text.contains(r#""outcome":"applied_partial""#), "{text}");
        let rejected = DirectoryAck {
            generation: 9,
            view: DirectoryView::Auth,
            consumer: "kunlun-dispatch".into(),
            status: AckStatus::Rejected,
            digest: "sha256:cd".into(),
            detail: Some("digest mismatch".into()),
            txn_results: vec![],
        };
        assert_eq!(DirectoryAck::decode(&rejected.encode().unwrap()).unwrap(), rejected);
        let bad = DirectoryAck {
            txn_results: ack.txn_results.clone(),
            ..rejected
        };
        assert!(
            DirectoryAck::decode(&bad.encode().unwrap()).is_err(),
            "only an applied funding push carries results"
        );
        assert_eq!(DirectoryAck::decode(b"\x06{}"), Err(DirectoryError::Kind(0x06)));
        assert_eq!(DirectoryAck::from_json(b""), Err(DirectoryError::Empty));
    }

    #[test]
    fn subscriptions_round_trip() {
        let sub = SubscribeDirectory::new(
            "kunlun-dispatch",
            vec![DirectoryView::Auth],
            vec![AppliedView {
                view: DirectoryView::Auth,
                generation: 9,
                digest: "sha256:ab".into(),
            }],
        );
        let text = String::from_utf8(sub.to_json().unwrap()).unwrap();
        assert!(
            text.starts_with(r#"{"action":"subscribe_directory","service":"kunlun-dispatch","views":["auth"]"#),
            "{text}"
        );
        assert_eq!(SubscribeDirectory::from_json(text.as_bytes()).unwrap(), sub);
        let first = SubscribeDirectory::from_json(
            br#"{"action":"subscribe_directory","service":"kunlun-position","views":["funding"]}"#,
        )
        .unwrap();
        assert!(first.applied.is_empty());
        assert!(
            SubscribeDirectory::from_json(br#"{"action":"subscribe_control","service":"x","views":["auth"]}"#).is_err()
        );
        assert!(
            SubscribeDirectory::from_json(br#"{"action":"subscribe_directory","service":"x","views":[]}"#).is_err()
        );
        assert!(SubscribeDirectory::from_json(
            br#"{"action":"subscribe_directory","service":"x","views":["auth","auth"]}"#
        )
        .is_err());
        let ok = SubscribeAnswer {
            ok: true,
            error: None,
            generation: Some(9),
        };
        assert_eq!(serde_json::to_string(&ok).unwrap(), r#"{"ok":true,"generation":9}"#);
        let no: SubscribeAnswer = serde_json::from_str(r#"{"ok":false,"error":"unknown view"}"#).unwrap();
        assert_eq!(
            (no.ok, no.error.as_deref(), no.generation),
            (false, Some("unknown view"), None)
        );
        for v in DirectoryView::ALL {
            assert_eq!(serde_json::to_value(v).unwrap(), v.as_str());
        }
        assert_eq!(DirectoryView::Funding.consumer(), "kunlun-position");
    }

    fn risk_settings() -> RiskSettings {
        serde_json::from_str(
            r#"{"version":7,"day":"2026-11-10",
                "limits":[{"ccy":"CNY","mode":"pct","pct_bp":5000},{"ccy":"USD","mode":"amount","amount":"50000.00"}],
                "funding_adj":[{"ccy":"CNY","amount":"0.00","generation":12}],
                "levels":{"cna":[{"symbol":"000001","lower":{"pct_bp":-2000},"upper":{"pct_bp":1000}},
                                 {"symbol":"000002","lower":{"qty":0},"upper":{"qty":5000}}],
                          "fx":[{"symbol":"GBPUSD","lower":{"qty":-50000},"upper":{"qty":0}}]}}"#,
        )
        .unwrap()
    }

    #[test]
    fn trading_entries_carry_typed_risk_settings() {
        let entry = TradingEntry {
            full_account: acct("B0010000001"),
            status: AccountStatus::Active,
            markets: vec![Market::CnA, Market::Fx],
            name: None,
            risk: Some(risk_settings()),
            tasks: Vec::new(),
        };
        let push =
            DirectoryPush::build(header(10, PublishReason::Risk), ViewData::Trading(vec![entry.clone()])).unwrap();
        assert!(push.validate().is_ok(), "{:?}", push.validate());
        let bytes = push.encode().unwrap();
        let back = DirectoryPush::decode(&bytes).unwrap();
        assert_eq!(back, push);
        // The JSON of the entry is the documented shape, amounts in their shortest form.
        let v = serde_json::to_value(&push).unwrap();
        assert_eq!(v["manifest"]["reason"], "risk");
        let risk = &v["data"]["trading"][0]["risk"];
        assert_eq!(risk["day"], "2026-11-10");
        assert_eq!(
            risk["limits"][0],
            serde_json::json!({"ccy": "CNY", "mode": "pct", "pct_bp": 5000})
        );
        assert_eq!(
            risk["limits"][1],
            serde_json::json!({"ccy": "USD", "mode": "amount", "amount": "50000"})
        );
        assert_eq!(
            risk["levels"]["cna"][1],
            serde_json::json!({"symbol": "000002", "lower": {"qty": 0}, "upper": {"qty": 5000}})
        );
        assert_eq!(risk["levels"]["fx"][0]["lower"], serde_json::json!({"qty": -50000}));
        // A consumer that reads the entry and writes it again gets the same digest.
        let ViewData::Trading(entries) = &back.data else {
            unreachable!()
        };
        let again = ViewData::Trading(entries.clone()).digest().unwrap();
        assert_eq!(again, push.manifest.digest);
        // The digest is that of the untyped JSON as well, so a consumer that keeps the field
        // as plain JSON agrees.
        let untyped: Value = serde_json::to_value(entries).unwrap();
        assert_eq!(digest_of(&untyped), push.manifest.digest);
    }

    #[test]
    fn trading_entries_without_risk_settings_still_decode() {
        for text in [
            r#"{"full_account":"B0010000001","status":"active","markets":["cna"]}"#,
            r#"{"full_account":"B0010000001","status":"active","markets":["cna"],"risk":null}"#,
        ] {
            let e: TradingEntry = serde_json::from_str(text).unwrap();
            assert_eq!(e.risk, None, "{text}");
            assert!(
                !serde_json::to_string(&e).unwrap().contains("risk"),
                "absent settings are left out"
            );
        }
        // Entries with risk: null have the digest of the entries without the field.
        let parse = |text: &str| ViewData::Trading(serde_json::from_str(text).unwrap());
        let with_null = parse(r#"[{"full_account":"B0010000001","status":"active","markets":["cna"],"risk":null}]"#);
        let without = parse(r#"[{"full_account":"B0010000001","status":"active","markets":["cna"]}]"#);
        assert_eq!(with_null.digest().unwrap(), without.digest().unwrap());
        // Malformed settings do not decode.
        assert!(serde_json::from_str::<TradingEntry>(
            r#"{"full_account":"B0010000001","status":"active","risk":{"version":1}}"#
        )
        .is_err());
    }

    #[test]
    fn risk_publications_are_not_emergency_publications() {
        assert_eq!(serde_json::to_value(PublishReason::Risk).unwrap(), "risk");
        assert_eq!(
            serde_json::from_str::<PublishReason>(r#""risk""#).unwrap(),
            PublishReason::Risk
        );
        let push = DirectoryPush::build(header(11, PublishReason::Risk), trading()).unwrap();
        assert_eq!(push.manifest.base_generation, None);
        assert!(push.validate().is_ok());
    }

    const TASK: &str = r#"{"task_id":12,"rev":3,"rev_us":1762913100000000,"changed":["goals","deadline"],"substantive":true,
        "market":"cna","symbol":"600519","symbol_name":"贵州茅台","ccy":"CNY",
        "goals":{"qty":{"cmp":"gte","value":20000},"value":{"cmp":"gte","value":"30000000.00"},"avg_cost":{"cmp":"lte","value":"1650.00"}},
        "prev":{"rev":2,"goals":{"qty":{"cmp":"gte","value":15000}},"deadline":"2026-11-13"},
        "deadline":"2026-11-15","last_trading_day":"2026-11-13","note":"分三天建仓，避开午盘",
        "status":"in_progress","status_rev":3,"judged_from":"2026-11-12","assigned_us":1762826520000000,"created_by":"mgr_a001",
        "last_eval":{"day":"2026-11-12","rev":2,"at_us":1762905604000000,"basis":"day_open","status":"in_progress","late":false,"cost_exact":true,
                     "qty":12000,"value":"20400000.00","avg_cost":"1630.407500","mark":"1700.00","mark_kind":"close","mark_ts_us":1762844400000000,
                     "goals":{"qty":{"diff":8000,"met":false},"value":{"diff":"9600000","met":false},"avg_cost":{"diff":"19.592500","met":true}}}}"#;

    #[test]
    fn trading_entries_carry_typed_tasks() {
        let task: TaskEntry = serde_json::from_str(TASK).unwrap();
        assert!(task.validate().is_ok(), "{:?}", task.validate());
        let entry = TradingEntry {
            full_account: acct("B0010000001"),
            status: AccountStatus::Active,
            markets: vec![Market::CnA],
            name: None,
            risk: None,
            tasks: vec![task.clone()],
        };
        let push = DirectoryPush::build(header(12, PublishReason::Task), ViewData::Trading(vec![entry])).unwrap();
        assert!(push.validate().is_ok(), "{:?}", push.validate());
        let back = DirectoryPush::decode(&push.encode().unwrap()).unwrap();
        assert_eq!(back, push);
        let v = serde_json::to_value(&push).unwrap();
        assert_eq!(v["manifest"]["reason"], "task");
        let t = &v["data"]["trading"][0]["tasks"][0];
        assert_eq!(
            (t["task_id"].as_u64(), t["status"].as_str(), t["deadline"].as_str()),
            (Some(12), Some("in_progress"), Some("2026-11-15"))
        );
        assert_eq!(
            t["goals"]["avg_cost"],
            serde_json::json!({"cmp": "lte", "value": "1650.00"}),
            "a price keeps its scale"
        );
        assert_eq!(
            t["goals"]["value"]["value"], "30000000",
            "an amount is written in its shortest form"
        );
        assert_eq!(t["last_eval"]["avg_cost"], "1630.407500");
        // A consumer that reads the entries and writes them again gets the same digest.
        let ViewData::Trading(entries) = &back.data else {
            unreachable!()
        };
        assert_eq!(
            ViewData::Trading(entries.clone()).digest().unwrap(),
            push.manifest.digest
        );
        assert_eq!(digest_of(&serde_json::to_value(entries).unwrap()), push.manifest.digest);
    }

    #[test]
    fn views_without_tasks_keep_their_digest() {
        // An entry without tasks writes no `tasks` field: its digest is that of the JSON that
        // predates the field.
        let ViewData::Trading(entries) = trading() else {
            unreachable!()
        };
        let text = serde_json::to_string(&entries).unwrap();
        assert!(!text.contains("tasks"), "{text}");
        let before = serde_json::json!([{"full_account": "B0010000001", "status": "active", "markets": ["cna", "fx"], "name": "茅台账户"}]);
        assert_eq!(trading().digest().unwrap(), digest_of(&before));
        // Older entries and entries with an empty list decode to no tasks.
        for text in [
            r#"{"full_account":"B0010000001","status":"active","markets":["cna"]}"#,
            r#"{"full_account":"B0010000001","status":"active","markets":["cna"],"tasks":[]}"#,
        ] {
            let e: TradingEntry = serde_json::from_str(text).unwrap();
            assert!(e.tasks.is_empty(), "{text}");
        }
        // Malformed tasks do not decode.
        assert!(serde_json::from_str::<TradingEntry>(
            r#"{"full_account":"B0010000001","status":"active","tasks":[{"task_id":1}]}"#
        )
        .is_err());
    }

    #[test]
    fn task_publications_are_not_emergency_publications() {
        assert_eq!(serde_json::to_value(PublishReason::Task).unwrap(), "task");
        assert_eq!(
            serde_json::from_str::<PublishReason>(r#""task""#).unwrap(),
            PublishReason::Task
        );
        let push = DirectoryPush::build(header(13, PublishReason::Task), trading()).unwrap();
        assert_eq!(push.manifest.base_generation, None);
        assert!(push.validate().is_ok());
    }

    #[test]
    fn entries_become_client_records() {
        let ViewData::Auth(a) = auth() else { unreachable!() };
        let r = a[1].to_client_record();
        assert_eq!(
            (r.full_account, r.status, r.password_hash.as_deref()),
            (acct("B0010000001"), AccountStatus::Active, Some("$argon2id$v=19$y"))
        );
        let ViewData::Trading(t) = trading() else {
            unreachable!()
        };
        let r = t[0].to_client_record();
        assert!(r.can_trade(Market::CnA));
        assert_eq!(r.name.as_deref(), Some("茅台账户"));
        let digests = ViewDigests {
            auth: "a".into(),
            trading: "t".into(),
            funding: "f".into(),
        };
        assert_eq!(DirectoryView::ALL.map(|v| digests.get(v)), ["a", "t", "f"]);
    }
}
