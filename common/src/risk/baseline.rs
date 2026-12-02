//! K7 `risk_baseline`: the account service asks kunlun-system for the cash and positions a risk
//! day starts from.
//!
//! ```text
//! request = [0x01 KIND_PREFIX_QUERY][UTF-8 JSON of one RiskBaselineRequest]   (SystemClient::risk_baseline)
//! answer  = UTF-8 JSON of one RiskBaselineReply                                (ProcessReply)
//! ```
//!
//! ```json
//! {"action":"risk_baseline","day":"2026-11-10","generation":41,"markets":["cna"],
//!  "modes":{"cna":"shadow"},"service":"kunlun-account"}
//!
//! {"status":"ok","day":"2026-11-10","generation":41,"funding_generation":41,
//!  "synced_us":1762732803000000,"markets":["cna"],
//!  "accounts":[{"full_account":"A0010000001","fund_code":"A001",
//!               "cash":[{"ccy":"CNY","cash":"1200000","margin":"0"}],
//!               "positions":[{"market":"cna","symbol":"600519","qty":2000,"q_open":2000}],
//!               "reply_seq_hwm":88123}]}
//!
//! {"status":"not_ready","retry_after_ms":5000}
//! {"status":"unavailable","retry_after_ms":5000}
//! ```
//!
//! | Field | Meaning |
//! |---|---|
//! | `day` | the risk day the account service starts (the Asia/Shanghai date of the first `scheduled` or `catch_up` publication of the day) |
//! | `generation` | that publication; kunlun-system answers only once the position service acknowledged a `funding` view of at least this generation |
//! | `markets` | the markets the account service tracks (`shadow` or `enforce`); the answer carries positions of these markets |
//! | `modes` | the mode of each of `markets` (informational) |
//! | `status` | `ok`; `not_ready` (the position service has not applied the publication's funding yet); `unavailable` (the position service or the data service did not answer) |
//! | `funding_generation` | the `funding` generation the position service acknowledged when the rows were read |
//! | `accounts` | every account the position service books cash or positions for: cash per currency (`cash`, and `margin`, the unrealized loss of its FX positions) and the cash-class positions of `markets` (`qty` now, `q_open` at the start of the market's trading day) |
//! | `reply_seq_hwm` | the highest report sequence the position service applied for the account; fills above it are not in `qty` yet |
//!
//! kunlun-system stores the answer (one row per account and day) before it answers and gives the
//! stored answer to every later request of the same day; a request naming a market the stored
//! answer lacks adds that market's positions as read then (each with its own `synced_us`). It
//! returns the position service's rows as read: which figure is the baseline of which market is
//! the account service's market rules. An earlier kunlun-system answers `{"ok":false,"error":…}`
//! ([`RiskBaselineError::Refused`]).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{RiskDay, RiskMode};
use crate::account_id::FullAccount;
use crate::manager::check;
use crate::market::Market;
use crate::position::{Amount, Ccy};
use crate::wire::codec::validate_symbol;

/// The `action` of the request.
pub const ACTION_RISK_BASELINE: &str = "risk_baseline";

/// The request (`0x01`; see the module documentation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskBaselineRequest {
    /// Risk day to start.
    pub day: RiskDay,
    /// The publication that started it.
    pub generation: u64,
    /// Markets the account service tracks.
    pub markets: Vec<Market>,
    /// Mode of each tracked market.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub modes: BTreeMap<Market, RiskMode>,
    /// Requesting service.
    pub service: String,
}

#[derive(Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum TaggedRequestOut<'a> {
    RiskBaseline(&'a RiskBaselineRequest),
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum TaggedRequestIn {
    RiskBaseline(RiskBaselineRequest),
}

impl RiskBaselineRequest {
    /// A request of `service` for `day`, started by publication `generation`, for `markets`.
    pub fn new(day: RiskDay, generation: u64, markets: Vec<Market>, service: impl Into<String>) -> Self {
        Self {
            day,
            generation,
            markets,
            modes: BTreeMap::new(),
            service: service.into(),
        }
    }

    /// Checks the service name, that the markets are distinct and not empty, and that `modes`
    /// names only tracked markets with a tracking mode.
    pub fn validate(&self) -> Result<(), String> {
        check::check_text("service", &self.service, 32, false)?;
        if self.generation == 0 {
            return Err("generation must be greater than 0".into());
        }
        let distinct: BTreeSet<Market> = self.markets.iter().copied().collect();
        if distinct.is_empty() || distinct.len() != self.markets.len() {
            return Err("markets must be distinct and not empty".into());
        }
        for (m, mode) in &self.modes {
            if !distinct.contains(m) || !mode.is_tracked() {
                return Err(format!(
                    "modes names {m} as {}; only the requested markets with shadow or enforce belong there",
                    mode.as_str()
                ));
            }
        }
        Ok(())
    }

    /// JSON body with its `action`: `{"action":"risk_baseline",…}`.
    pub fn to_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(&TaggedRequestOut::RiskBaseline(self))
    }

    /// Decode a JSON body (with `"action":"risk_baseline"`) and validate it.
    pub fn from_json(body: &[u8]) -> Result<Self, String> {
        let TaggedRequestIn::RiskBaseline(req) =
            serde_json::from_slice(body).map_err(|e| format!("not a risk_baseline request: {e}"))?;
        req.validate()?;
        Ok(req)
    }
}

/// Cash of one account in one currency at the baseline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineCash {
    /// Currency.
    pub ccy: Ccy,
    /// Cash the position service books: transfers, A-share fill flows and realized FX PnL.
    pub cash: Amount,
    /// Held as margin: the unrealized loss of the account's FX positions in this currency.
    #[serde(default)]
    pub margin: Amount,
}

/// One cash-class position at the baseline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselinePosition {
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Signed quantity when read.
    pub qty: i64,
    /// Signed quantity at the start of the market's trading day.
    pub q_open: i64,
    /// When this position was read, when later than the answer's `synced_us` (a market added
    /// during the day).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synced_us: Option<i64>,
}

/// One account at the baseline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineAccount {
    /// Account.
    pub full_account: FullAccount,
    /// Fund of the account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fund_code: Option<String>,
    /// Cash per currency.
    #[serde(default)]
    pub cash: Vec<BaselineCash>,
    /// Cash-class positions of the requested markets.
    #[serde(default)]
    pub positions: Vec<BaselinePosition>,
    /// The highest report sequence the position service applied for the account; absent when
    /// the position service does not report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_seq_hwm: Option<u64>,
}

impl BaselineAccount {
    /// Cash of `ccy`.
    pub fn cash_of(&self, ccy: Ccy) -> Option<&BaselineCash> {
        self.cash.iter().find(|c| c.ccy == ccy)
    }

    /// Position of `symbol` in `market`.
    pub fn position(&self, market: Market, symbol: &str) -> Option<&BaselinePosition> {
        self.positions.iter().find(|p| p.market == market && p.symbol == symbol)
    }
}

/// The baseline of one risk day (the `ok` answer).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskBaseline {
    /// Risk day.
    pub day: RiskDay,
    /// The publication that started the day.
    pub generation: u64,
    /// The `funding` generation the position service had acknowledged.
    pub funding_generation: u64,
    /// When the rows were read.
    pub synced_us: i64,
    /// Markets whose positions the answer carries; a tracked market missing here has no baseline
    /// positions yet.
    #[serde(default)]
    pub markets: Vec<Market>,
    /// Accounts.
    #[serde(default)]
    pub accounts: Vec<BaselineAccount>,
}

impl RiskBaseline {
    /// The account `account`.
    pub fn account(&self, account: &FullAccount) -> Option<&BaselineAccount> {
        self.accounts.iter().find(|a| a.full_account == *account)
    }

    /// Checks that accounts, their currencies and their positions are distinct, symbols are well
    /// formed, and every position belongs to one of `markets`.
    pub fn validate(&self) -> Result<(), String> {
        let markets: BTreeSet<Market> = self.markets.iter().copied().collect();
        if markets.len() != self.markets.len() {
            return Err("markets must be distinct".into());
        }
        let mut accounts = BTreeSet::new();
        for a in &self.accounts {
            if !accounts.insert(a.full_account) {
                return Err(format!("account {} appears twice", a.full_account));
            }
            let mut ccys = BTreeSet::new();
            if let Some(c) = a.cash.iter().find(|c| !ccys.insert(c.ccy)) {
                return Err(format!("account {} repeats currency {}", a.full_account, c.ccy));
            }
            let mut keys = BTreeSet::new();
            for p in &a.positions {
                validate_symbol(&p.symbol).map_err(|e| format!("account {}: {e}", a.full_account))?;
                if !markets.contains(&p.market) {
                    return Err(format!(
                        "account {}: position {}:{} is outside the answer's markets",
                        a.full_account, p.market, p.symbol
                    ));
                }
                if !keys.insert((p.market, p.symbol.as_str())) {
                    return Err(format!(
                        "account {} repeats position {}:{}",
                        a.full_account, p.market, p.symbol
                    ));
                }
            }
        }
        Ok(())
    }
}

/// kunlun-system's answer to a [`RiskBaselineRequest`], tagged by `status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RiskBaselineReply {
    /// The baseline.
    Ok(RiskBaseline),
    /// The position service has not acknowledged the publication's funding yet; ask again after
    /// `retry_after_ms`.
    NotReady {
        /// Suggested wait.
        retry_after_ms: u64,
    },
    /// The position service or the data service did not answer; ask again after
    /// `retry_after_ms`.
    Unavailable {
        /// Suggested wait.
        retry_after_ms: u64,
    },
}

/// Why an answer to a [`RiskBaselineRequest`] cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RiskBaselineError {
    /// No bytes.
    #[error("empty risk baseline answer")]
    Empty,
    /// kunlun-system refused the request (`{"ok":false,"error":…}`), for example an earlier one
    /// that does not know the action.
    #[error("kunlun-system refused the risk baseline request: {0}")]
    Refused(String),
    /// The body is not the expected JSON.
    #[error("risk baseline answer is not valid: {0}")]
    Json(String),
    /// The answer decoded but breaks a rule.
    #[error("invalid risk baseline answer: {0}")]
    Invalid(String),
}

#[derive(Deserialize)]
struct RefusedReply {
    ok: bool,
    #[serde(default)]
    error: String,
}

impl RiskBaselineReply {
    /// The suggested wait of a `not_ready` or `unavailable` answer.
    pub fn retry_after_ms(&self) -> Option<u64> {
        match self {
            RiskBaselineReply::Ok(_) => None,
            RiskBaselineReply::NotReady { retry_after_ms } | RiskBaselineReply::Unavailable { retry_after_ms } => {
                Some(*retry_after_ms)
            }
        }
    }

    /// JSON body.
    pub fn to_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    /// Decode a JSON body and validate an `ok` answer.
    pub fn from_json(body: &[u8]) -> Result<Self, RiskBaselineError> {
        if body.is_empty() {
            return Err(RiskBaselineError::Empty);
        }
        match serde_json::from_slice::<Self>(body) {
            Ok(reply) => {
                if let RiskBaselineReply::Ok(b) = &reply {
                    b.validate().map_err(RiskBaselineError::Invalid)?;
                }
                Ok(reply)
            }
            Err(e) => match serde_json::from_slice::<RefusedReply>(body) {
                Ok(r) if !r.ok => Err(RiskBaselineError::Refused(r.error)),
                _ => Err(RiskBaselineError::Json(e.to_string())),
            },
        }
    }
}
