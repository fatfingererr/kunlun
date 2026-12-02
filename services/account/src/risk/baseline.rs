//! The baseline of every risk day: when a new day is due, and the request to kunlun-system.
//!
//! # When a risk day is due ([`DayTracker`])
//!
//! The risk day is the Asia/Shanghai date of the first `scheduled` or `catch_up` publication of
//! the day. Every `trading` view the account service applies goes through
//! [`DayTracker::observe`] before the shards receive it:
//!
//! | Publication | Effect |
//! |---|---|
//! | `scheduled`, `catch_up` of a later date | that date becomes due, with the publication's generation |
//! | `scheduled`, `catch_up` of the due date | replaces a provisional generation (see below) |
//! | any other of a later date, within [`BOOTSTRAP`] after start | that date becomes due, provisionally: the account service may have missed the day's scheduled publication while it was down |
//! | any other of a later date, later on | nothing (`account.risk: day.unconfirmed`); `manual`, `security`, `emergency` and `risk` publications only change settings |
//!
//! The generation names the publication whose `funding` view the position service must have
//! acknowledged before kunlun-system answers; a provisional day due by a publication without a
//! `funding` view (`risk`, `emergency`) keeps the generation due before it. The due day is kept
//! in `{data_dir}/risk/day.json` (temporary file, synced, renamed), so a restart knows it
//! whatever publication was applied last.
//!
//! Each shard's engine is told the due day (`expect_day`) before it applies a view and in every
//! batch; until the day's baseline arrives, its tracked markets refuse new orders with 6000.
//!
//! # Requesting it ([`BaselineTask`])
//!
//! Every shard publishes what its engine still needs ([`super::view::NeededBaseline`]): a new day
//! with every tracked market, or the tracked markets the current day has no positions for. The
//! task asks kunlun-system (K7, `risk_baseline`) for the latest day needed with every market any
//! shard needs and the modes of those markets. The `ok` answer goes to every shard
//! ([`ShardMessage::RiskBaseline`]), whose engine keeps the accounts that shard owns.
//! `not_ready`, `unavailable`, a refusal (an earlier kunlun-system) and a failed request are
//! retried every `baseline_retry_ms`; the tracked markets stay not ready meanwhile.
//!
//! Log events: `account.risk: day.due|day.unconfirmed|baseline.request|baseline.received|baseline.retry|baseline.refused`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::DateTime;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tracing::{info, warn};

use kunlun_common::directory::{Manifest, PublishReason};
use kunlun_common::market::Market;
use kunlun_common::risk::{RiskBaselineError, RiskBaselineReply, RiskBaselineRequest, RiskDay};
use kunlun_common::risk_management::{Dispatcher, ShardMessage};
use kunlun_common::system_redundant_client::SystemClient;
use kunlun_risk::RiskConfig;

use super::view::{market_list, RiskViews};
use crate::config::SERVICE_NAME;
use crate::metrics::Metrics;

/// File of the due risk day under the risk directory.
pub const DAY_FILE: &str = "day.json";
/// After start, publications of any reason can make a later date due.
pub const BOOTSTRAP: Duration = Duration::from_secs(60);
/// Time a `risk_baseline` request may take. On a new day kunlun-system waits up to 30 s for the
/// position service's acknowledgment of the funding, then reads the cash and positions from the
/// position service (K27) and writes the baseline rows to its store before it answers; the limit
/// leaves room for both after the longest wait, so a slow but successful answer is not dropped and
/// asked for again from the start.
pub const BASELINE_TIMEOUT: Duration = Duration::from_secs(60);
/// Interval at which the task looks for needs when nothing woke it.
const POLL: Duration = Duration::from_secs(1);

/// The risk day due.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DueDay {
    /// Risk day.
    pub day: RiskDay,
    /// The publication to name in the baseline request.
    pub generation: u64,
    /// Due by a publication other than `scheduled` or `catch_up`.
    #[serde(default)]
    pub provisional: bool,
}

/// The Asia/Shanghai date of a publication time.
pub fn risk_day_of(published_us: i64) -> Option<RiskDay> {
    let at = DateTime::from_timestamp_micros(published_us)?;
    RiskDay::from_date(at.with_timezone(&chrono_tz::Asia::Shanghai).date_naive())
}

/// Which risk day is due, from the `trading` views applied.
pub struct DayTracker {
    due: Mutex<Option<DueDay>>,
    unconfirmed: Mutex<Option<RiskDay>>,
    path: Option<PathBuf>,
    started: Instant,
    wake: Notify,
}

impl DayTracker {
    /// A tracker keeping the due day in `path` (read now when it exists).
    pub fn new(path: Option<PathBuf>) -> Arc<Self> {
        let due = path.as_deref().and_then(load_due);
        if let Some(d) = due {
            info!(
                "account.risk: day.restored day={} gen={} provisional={}",
                d.day, d.generation, d.provisional
            );
        }
        Arc::new(Self {
            due: Mutex::new(due),
            unconfirmed: Mutex::new(None),
            path,
            started: Instant::now(),
            wake: Notify::new(),
        })
    }

    /// The day due.
    pub fn due(&self) -> Option<DueDay> {
        *self.due.lock()
    }

    /// Take the publication of an applied `trading` view; returns the due day when it changed.
    pub fn observe(&self, m: &Manifest) -> Option<DueDay> {
        let day = risk_day_of(m.published_us)?;
        let starts_day = matches!(m.reason, PublishReason::Scheduled | PublishReason::CatchUp);
        let with_funding = !matches!(m.reason, PublishReason::Risk | PublishReason::Emergency);
        let mut g = self.due.lock();
        let cur = *g;
        let next = match cur {
            Some(d) if d.day > day => None,
            Some(d) if d.day == day => (starts_day && d.provisional).then_some(DueDay {
                day,
                generation: m.generation,
                provisional: false,
            }),
            _ if starts_day => Some(DueDay {
                day,
                generation: m.generation,
                provisional: false,
            }),
            _ if self.started.elapsed() <= BOOTSTRAP => {
                let generation = if with_funding {
                    Some(m.generation)
                } else {
                    cur.map(|d| d.generation)
                };
                generation.map(|generation| DueDay {
                    day,
                    generation,
                    provisional: true,
                })
            }
            _ => {
                drop(g);
                let mut seen = self.unconfirmed.lock();
                if *seen != Some(day) {
                    *seen = Some(day);
                    info!(
                        "account.risk: day.unconfirmed day={day} gen={} reason={:?} hint=\"the risk day starts with its scheduled or catch_up publication\"",
                        m.generation,
                        m.reason
                    );
                }
                return None;
            }
        };
        let next = next?;
        *g = Some(next);
        drop(g);
        if let Some(path) = &self.path {
            if let Err(e) = save_due(path, &next) {
                warn!("account.risk: day.save.failed path=\"{}\" err=\"{e}\"", path.display());
            }
        }
        info!(
            "account.risk: day.due day={} gen={} reason={:?} provisional={}",
            next.day, next.generation, m.reason, next.provisional
        );
        self.wake.notify_one();
        Some(next)
    }

    /// Wait until a day becomes due.
    pub async fn woken(&self) {
        self.wake.notified().await;
    }
}

fn load_due(path: &Path) -> Option<DueDay> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return None;
        }
        Err(e) => {
            warn!("account.risk: day.unreadable path=\"{}\" err=\"{e}\"", path.display());
            return None;
        }
    };
    match serde_json::from_slice(&bytes) {
        Ok(d) => Some(d),
        Err(e) => {
            warn!("account.risk: day.unreadable path=\"{}\" err=\"{e}\"", path.display());
            None
        }
    }
}

fn save_due(path: &Path, due: &DueDay) -> std::io::Result<()> {
    use std::io::Write as _;
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let body = serde_json::to_vec(due).map_err(std::io::Error::other)?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&body)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

/// Where baselines come from.
#[async_trait]
pub trait BaselineSource: Send + Sync + 'static {
    /// Ask for the baseline of `request`.
    async fn risk_baseline(&self, request: &RiskBaselineRequest) -> anyhow::Result<RiskBaselineReply>;
}

#[async_trait]
impl BaselineSource for SystemClient {
    async fn risk_baseline(&self, request: &RiskBaselineRequest) -> anyhow::Result<RiskBaselineReply> {
        SystemClient::risk_baseline(self, request, BASELINE_TIMEOUT).await
    }
}

/// What one round of the task did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Round {
    /// No shard needs a baseline.
    Idle,
    /// The baseline arrived and went to every shard.
    Delivered,
    /// The request failed or kunlun-system cannot answer yet.
    Retry,
}

/// Requests the baselines the shards need.
pub struct BaselineTask {
    source: Arc<dyn BaselineSource>,
    views: Arc<RiskViews>,
    days: Arc<DayTracker>,
    dispatcher: Arc<Dispatcher>,
    config: RiskConfig,
    metrics: Arc<Metrics>,
}

impl BaselineTask {
    /// A task asking `source` and handing the answers to the shards of `dispatcher`.
    pub fn new(
        source: Arc<dyn BaselineSource>,
        views: Arc<RiskViews>,
        days: Arc<DayTracker>,
        dispatcher: Arc<Dispatcher>,
        config: RiskConfig,
        metrics: Arc<Metrics>,
    ) -> Self {
        Self {
            source,
            views,
            days,
            dispatcher,
            config,
            metrics,
        }
    }

    /// Run until aborted.
    pub fn spawn(self) -> JoinHandle<()> {
        tokio::spawn(self.run())
    }

    /// Round after round; after a delivery or a failure the next one waits `baseline_retry_ms`
    /// unless a new day becomes due.
    pub async fn run(self) {
        let retry = Duration::from_millis(self.config.baseline_retry_ms.max(1));
        loop {
            let wait = match self.run_once().await {
                Round::Idle => POLL,
                Round::Delivered | Round::Retry => retry,
            };
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = self.days.woken() => {}
            }
        }
    }

    /// The request covering what the shards need: the latest day needed, every market any shard
    /// needs for it, and the highest generation named for it.
    pub fn request(&self) -> Option<RiskBaselineRequest> {
        let needs = self.views.needs();
        let day = needs.iter().map(|n| n.day).max()?;
        let mut markets = BTreeSet::new();
        let mut generation = 0;
        for n in needs.iter().filter(|n| n.day == day) {
            markets.extend(n.markets.iter().copied());
            generation = generation.max(n.generation);
        }
        if generation == 0 {
            warn!("account.risk: baseline.no_generation day={day} hint=\"no directory publication names the day\"");
            return None;
        }
        let markets: Vec<Market> = Market::ALL.into_iter().filter(|m| markets.contains(m)).collect();
        let mut req = RiskBaselineRequest::new(day, generation, markets.clone(), SERVICE_NAME);
        req.modes = markets
            .iter()
            .map(|m| (*m, self.config.mode(*m)))
            .filter(|(_, mode)| mode.is_tracked())
            .collect();
        Some(req)
    }

    /// One round: ask for what the shards need, if anything, and deliver the answer.
    pub async fn run_once(&self) -> Round {
        let Some(req) = self.request() else {
            return Round::Idle;
        };
        let retry_ms = self.config.baseline_retry_ms;
        Metrics::inc(&self.metrics.risk_baseline_requests);
        info!(
            "account.risk: baseline.request day={} gen={} markets={}",
            req.day,
            req.generation,
            market_list(&req.markets)
        );
        let retry = |status: &str, detail: String| {
            Metrics::inc(&self.metrics.risk_baseline_retries);
            warn!(
                "account.risk: baseline.retry day={} gen={} status={status} retry.ms={retry_ms} detail=\"{detail}\"",
                req.day, req.generation
            );
            Round::Retry
        };
        match self.source.risk_baseline(&req).await {
            Ok(RiskBaselineReply::Ok(baseline)) => {
                Metrics::inc(&self.metrics.risk_baseline_received);
                info!(
                    "account.risk: baseline.received day={} gen={} funding.gen={} markets={} accounts={} synced.us={}",
                    baseline.day,
                    baseline.generation,
                    baseline.funding_generation,
                    market_list(&baseline.markets),
                    baseline.accounts.len(),
                    baseline.synced_us
                );
                let baseline = Arc::new(baseline);
                self.dispatcher
                    .broadcast(|| ShardMessage::RiskBaseline(baseline.clone()));
                Round::Delivered
            }
            Ok(RiskBaselineReply::NotReady { retry_after_ms }) => {
                retry("not_ready", format!("kunlun-system suggests {retry_after_ms} ms"))
            }
            Ok(RiskBaselineReply::Unavailable { retry_after_ms }) => {
                retry("unavailable", format!("kunlun-system suggests {retry_after_ms} ms"))
            }
            Err(e) => match e.downcast_ref::<RiskBaselineError>() {
                Some(RiskBaselineError::Refused(why)) => {
                    Metrics::inc(&self.metrics.risk_baseline_retries);
                    warn!(
                            "account.risk: baseline.refused day={} gen={} retry.ms={retry_ms} err=\"{why}\" hint=\"kunlun-system must answer risk_baseline; tracked markets stay not ready\"",
                            req.day,
                            req.generation
                        );
                    Round::Retry
                }
                _ => retry("error", format!("{e:#}")),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use kunlun_common::directory::DirectoryView;
    use kunlun_common::risk::RiskBaseline;
    use kunlun_common::risk::RiskMode;

    use crate::risk::view::{NeededBaseline, ShardState};

    fn manifest(generation: u64, reason: PublishReason, published_us: i64) -> Manifest {
        Manifest {
            schema: 1,
            generation,
            published_us,
            reason,
            base_generation: (reason == PublishReason::Emergency).then_some(generation - 1),
            ledger_hwm: 0,
            effective_days: BTreeMap::new(),
            view: DirectoryView::Trading,
            count: 0,
            digest: String::new(),
        }
    }

    /// 2026-11-10 08:00:00 Asia/Shanghai.
    const NOV10_0800: i64 = 1_794_268_800_000_000;
    const HOUR: i64 = 3_600_000_000;

    fn day(s: &str) -> RiskDay {
        s.parse().unwrap()
    }

    #[test]
    fn the_risk_day_is_the_shanghai_date_of_the_publication() {
        assert_eq!(risk_day_of(NOV10_0800), Some(day("2026-11-10")));
        assert_eq!(
            risk_day_of(NOV10_0800 - 9 * HOUR),
            Some(day("2026-11-09")),
            "23:00 the day before"
        );
        assert_eq!(
            risk_day_of(NOV10_0800 + 15 * HOUR + 59 * 60_000_000),
            Some(day("2026-11-10")),
            "23:59"
        );
    }

    #[test]
    fn scheduled_and_catch_up_publications_start_a_day() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("risk").join(DAY_FILE);
        let t = DayTracker::new(Some(path.clone()));
        assert_eq!(t.due(), None);
        let first = t.observe(&manifest(41, PublishReason::Scheduled, NOV10_0800)).unwrap();
        assert_eq!(
            first,
            DueDay {
                day: day("2026-11-10"),
                generation: 41,
                provisional: false
            }
        );
        // Later publications of the same day change nothing.
        assert_eq!(t.observe(&manifest(42, PublishReason::Risk, NOV10_0800 + HOUR)), None);
        assert_eq!(
            t.observe(&manifest(43, PublishReason::Manual, NOV10_0800 + 2 * HOUR)),
            None
        );
        assert_eq!(
            t.observe(&manifest(44, PublishReason::CatchUp, NOV10_0800 + 3 * HOUR)),
            None
        );
        // The next day's catch-up.
        let next = t
            .observe(&manifest(50, PublishReason::CatchUp, NOV10_0800 + 25 * HOUR))
            .unwrap();
        assert_eq!((next.day, next.generation), (day("2026-11-11"), 50));
        // An earlier date never goes back.
        assert_eq!(t.observe(&manifest(51, PublishReason::Scheduled, NOV10_0800)), None);
        // A restart reads the day kept in the file.
        assert_eq!(DayTracker::new(Some(path)).due(), Some(next));
    }

    #[test]
    fn other_publications_start_a_day_only_right_after_start() {
        // A restart after the day's scheduled publication was missed: the current publication
        // is a risk one, which pushes no funding, so the generation due before is kept.
        let t = DayTracker::new(None);
        t.observe(&manifest(40, PublishReason::Scheduled, NOV10_0800 - 24 * HOUR));
        let d = t
            .observe(&manifest(45, PublishReason::Risk, NOV10_0800 + HOUR))
            .unwrap();
        assert_eq!(
            d,
            DueDay {
                day: day("2026-11-10"),
                generation: 40,
                provisional: true
            }
        );
        // The day's scheduled publication replaces the provisional generation.
        let d = t.observe(&manifest(41, PublishReason::Scheduled, NOV10_0800)).unwrap();
        assert_eq!(
            d,
            DueDay {
                day: day("2026-11-10"),
                generation: 41,
                provisional: false
            }
        );
        // A manual publication pushes funding: its own generation.
        let fresh = DayTracker::new(None);
        assert_eq!(
            fresh
                .observe(&manifest(60, PublishReason::Manual, NOV10_0800))
                .unwrap()
                .generation,
            60
        );
        // Nothing known and no funding: nothing to name.
        assert_eq!(
            DayTracker::new(None).observe(&manifest(61, PublishReason::Emergency, NOV10_0800)),
            None
        );
    }

    struct Fixed(
        Mutex<Vec<anyhow::Result<RiskBaselineReply>>>,
        Mutex<Vec<RiskBaselineRequest>>,
    );

    #[async_trait]
    impl BaselineSource for Fixed {
        async fn risk_baseline(&self, request: &RiskBaselineRequest) -> anyhow::Result<RiskBaselineReply> {
            self.1.lock().push(request.clone());
            self.0.lock().remove(0)
        }
    }

    #[tokio::test]
    async fn the_task_asks_for_every_market_needed_and_retries() {
        let config = RiskConfig::with_modes(&[(Market::CnA, RiskMode::Shadow), (Market::Fx, RiskMode::Enforce)]);
        let views = RiskViews::new(2, &config);
        let clients = kunlun_common::customer::FileClientRepository::default();
        let (dispatcher, shards) = crate::risk::build_shards(&clients, 2, 8);
        let d = day("2026-11-10");
        let baseline = RiskBaseline {
            day: d,
            generation: 41,
            funding_generation: 41,
            synced_us: 1,
            markets: vec![Market::Fx, Market::CnA],
            accounts: Vec::new(),
        };
        let source = Arc::new(Fixed(
            Mutex::new(vec![
                Ok(RiskBaselineReply::NotReady { retry_after_ms: 5000 }),
                Err(anyhow::Error::new(RiskBaselineError::Refused("unknown action".into()))),
                Ok(RiskBaselineReply::Ok(baseline.clone())),
            ]),
            Mutex::new(Vec::new()),
        ));
        let metrics = Arc::new(Metrics::default());
        let task = BaselineTask::new(
            source.clone(),
            views.clone(),
            DayTracker::new(None),
            dispatcher,
            config,
            metrics.clone(),
        );
        assert_eq!(task.run_once().await, Round::Idle);
        for (i, markets) in [vec![Market::CnA], vec![Market::Fx, Market::CnA]]
            .into_iter()
            .enumerate()
        {
            let mut st = ShardState::initial(true);
            st.need = Some(NeededBaseline {
                day: d,
                generation: 41,
                markets,
            });
            views.shard(i).store(st);
        }
        assert_eq!(task.run_once().await, Round::Retry);
        assert_eq!(task.run_once().await, Round::Retry);
        assert_eq!(task.run_once().await, Round::Delivered);
        let req = source.1.lock()[0].clone();
        assert_eq!(
            (req.day, req.generation, req.markets.clone(), req.service.as_str()),
            (d, 41, vec![Market::Fx, Market::CnA], SERVICE_NAME)
        );
        assert_eq!(req.modes.get(&Market::CnA), Some(&RiskMode::Shadow));
        assert_eq!(Metrics::get(&metrics.risk_baseline_requests), 3);
        assert_eq!(Metrics::get(&metrics.risk_baseline_retries), 2);
        assert_eq!(Metrics::get(&metrics.risk_baseline_received), 1);
        for s in shards {
            match s.rx.try_recv() {
                Ok(ShardMessage::RiskBaseline(b)) => assert_eq!(*b, baseline),
                _ => panic!("every shard receives the baseline"),
            }
        }
    }
}
