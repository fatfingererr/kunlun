//! Client queries for same-day orders, individual orders, and historical reports by reply sequence or time.
//!
//! Responses are split by item count and byte budget. The final part sets `is_last`, and each
//! part must fit in a 64 KiB client frame. An empty result produces one part with an empty list.
//! Position queries (kinds 5–9) are answered by kunlun-position, to which dispatch routes them;
//! one that reaches account anyway is answered with status 4004 (`unsupported_message`).
//!
//! The risk plan (kind 10, body kind 8) comes from the read-only view of the shard that owns the
//! account ([`RiskViews`]), split into parts by [`RiskPlan::answer`](kunlun_common::risk::RiskPlan::answer).
//! Without a tracked market (no `[risk]`, `engine = "passthrough"`, or every market `off`) it is
//! answered with status 4004.
//!
//! The account's tasks (kind 11, body kind 10) come from the [`TaskBook`] of the applied
//! `trading` view, split into parts by [`Tasks::answer`](kunlun_common::task::Tasks::answer);
//! the header names the view's generation and publication time. Without directory views
//! (`[directory] enabled = false`), or before the first view is applied, it is answered with
//! status 4004.

use std::sync::Arc;

use tracing::debug;

use kunlun_common::account_id::FullAccount;
use kunlun_common::error::RejectCode;
use kunlun_common::wire::client::{OrderSnapshot, Query, QueryBody, QueryKind, QueryResponse, ReplyRecord};

use crate::directory::TaskBook;
use crate::link::Downlink;
use crate::metrics::Metrics;
use crate::order_cache::OrderCache;
use crate::reply_cache::ReplyCache;
use crate::risk::RiskViews;

/// Estimated upper bound on the encoded size of one order snapshot.
const ORDER_ITEM_BYTES: usize = 112;
/// Fixed bytes per report excluding the FIX payload.
const REPLY_ITEM_OVERHEAD: usize = 20;

/// Client query service.
pub struct QueryService {
    cache: Arc<OrderCache>,
    replies: Arc<ReplyCache>,
    downlink: Arc<Downlink>,
    metrics: Arc<Metrics>,
    batch_items: usize,
    batch_bytes: usize,
    risk: Option<Arc<RiskViews>>,
    tasks: Option<Arc<TaskBook>>,
}

impl QueryService {
    /// Create a query service.
    pub fn new(
        cache: Arc<OrderCache>,
        replies: Arc<ReplyCache>,
        downlink: Arc<Downlink>,
        metrics: Arc<Metrics>,
        batch_items: usize,
        batch_bytes: usize,
    ) -> Self {
        Self {
            cache,
            replies,
            downlink,
            metrics,
            batch_items: batch_items.max(1),
            batch_bytes,
            risk: None,
            tasks: None,
        }
    }

    /// Answer query kind 10 from `risk`; without it kind 10 is answered with 4004.
    pub fn with_risk(mut self, risk: Option<Arc<RiskViews>>) -> Self {
        self.risk = risk;
        self
    }

    /// Answer query kind 11 from `tasks`; without it, or before it holds a view, kind 11 is
    /// answered with 4004.
    pub fn with_tasks(mut self, tasks: Option<Arc<TaskBook>>) -> Self {
        self.tasks = tasks;
        self
    }

    /// Handle a query and deliver each response part to the originating session.
    pub fn handle(&self, session_id: u64, q: Query) {
        let responses = self.answer(&q);
        debug!(
            "account.query: answered sid={session_id} acct={} kind={:?} parts={}",
            q.full_account,
            q.kind,
            responses.len()
        );
        for r in responses {
            self.downlink.query_response(session_id, r);
        }
        Metrics::inc(&self.metrics.queries);
    }

    /// Build all response parts.
    pub fn answer(&self, q: &Query) -> Vec<QueryResponse> {
        let fa: &FullAccount = &q.full_account;
        match q.kind {
            QueryKind::Orders => {
                let items: Vec<OrderSnapshot> = self.cache.orders_of(fa).iter().map(|r| r.snapshot()).collect();
                chunk(
                    q.request_id,
                    items,
                    self.batch_items,
                    self.batch_bytes,
                    |_| ORDER_ITEM_BYTES,
                    QueryBody::Orders,
                )
            }
            QueryKind::Order(order_id) => match self.cache.get(fa, order_id) {
                Some(rec) => vec![QueryResponse {
                    request_id: q.request_id,
                    is_last: true,
                    status: 0,
                    body: QueryBody::Orders(vec![rec.snapshot()]),
                }],
                None => vec![QueryResponse {
                    request_id: q.request_id,
                    is_last: true,
                    status: RejectCode::OrderNotFound.as_u16(),
                    body: QueryBody::Empty,
                }],
            },
            QueryKind::RepliesSinceSeq(seq) => {
                let items: Vec<ReplyRecord> = self.replies.since_seq(fa, seq).iter().map(|r| r.to_record()).collect();
                chunk(
                    q.request_id,
                    items,
                    self.batch_items,
                    self.batch_bytes,
                    |r| REPLY_ITEM_OVERHEAD + r.fix.len(),
                    QueryBody::Replies,
                )
            }
            QueryKind::RepliesSinceUs(us) => {
                let items: Vec<ReplyRecord> = self.replies.since_us(fa, us).iter().map(|r| r.to_record()).collect();
                chunk(
                    q.request_id,
                    items,
                    self.batch_items,
                    self.batch_bytes,
                    |r| REPLY_ITEM_OVERHEAD + r.fix.len(),
                    QueryBody::Replies,
                )
            }
            QueryKind::RiskPlan => match self.risk.as_ref().and_then(|v| v.plan(fa)) {
                Some(plan) => plan.answer(q.request_id),
                None => unsupported(q.request_id),
            },
            QueryKind::Tasks => match self.tasks.as_ref().and_then(|b| b.tasks(fa)) {
                Some(tasks) => tasks.answer(q.request_id),
                None => unsupported(q.request_id),
            },
            QueryKind::Positions
            | QueryKind::PositionsIntraday
            | QueryKind::PositionsCosts
            | QueryKind::PositionsDrawdown
            | QueryKind::AccountPnl
            | QueryKind::AccountPnlDrawdown
            | QueryKind::OrderPnls(_)
            | QueryKind::Targets
            | QueryKind::AccountCash => unsupported(q.request_id),
        }
    }
}

/// The one part answering a query this service does not answer: status 4004.
fn unsupported(request_id: u32) -> Vec<QueryResponse> {
    vec![QueryResponse {
        request_id,
        is_last: true,
        status: RejectCode::UnsupportedMessage.as_u16(),
        body: QueryBody::Empty,
    }]
}

/// Split by item count and byte budget; return one empty part for an empty list.
fn chunk<T>(
    request_id: u32,
    items: Vec<T>,
    max_items: usize,
    max_bytes: usize,
    size_of: impl Fn(&T) -> usize,
    wrap: impl Fn(Vec<T>) -> QueryBody,
) -> Vec<QueryResponse> {
    let mut parts: Vec<Vec<T>> = Vec::new();
    let mut cur: Vec<T> = Vec::new();
    let mut cur_bytes = 0usize;
    for it in items {
        let sz = size_of(&it);
        if !cur.is_empty() && (cur.len() >= max_items || cur_bytes + sz > max_bytes) {
            parts.push(std::mem::take(&mut cur));
            cur_bytes = 0;
        }
        cur_bytes += sz;
        cur.push(it);
    }
    parts.push(cur);
    let n = parts.len();
    parts
        .into_iter()
        .enumerate()
        .map(|(i, p)| QueryResponse {
            request_id,
            is_last: i + 1 == n,
            status: 0,
            body: wrap(p),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::order_cache::tests::{fa, sample};
    use crate::reply_cache::CachedReply;
    use crate::wal::{WalHandle, ORDER_WAL_MAGIC, REPLY_WAL_MAGIC};
    use bytes::Bytes;

    fn service(items: usize, bytes: usize) -> QueryService {
        let metrics = Arc::new(Metrics::default());
        let (down, _rx) = Downlink::new(16, metrics.clone());
        QueryService::new(
            Arc::new(OrderCache::new(Arc::new(WalHandle::disabled("o", ORDER_WAL_MAGIC)))),
            Arc::new(ReplyCache::new(Arc::new(WalHandle::disabled("r", REPLY_WAL_MAGIC)))),
            down,
            metrics,
            items,
            bytes,
        )
    }

    fn q(kind: QueryKind) -> Query {
        Query {
            full_account: fa(1),
            request_id: 9,
            kind,
        }
    }

    #[test]
    fn empty_answers_have_one_last_part() {
        let s = service(10, 4096);
        let r = s.answer(&q(QueryKind::Orders));
        assert_eq!(r.len(), 1);
        assert!(r[0].is_last);
        assert_eq!(r[0].body, QueryBody::Orders(vec![]));
        let r = s.answer(&q(QueryKind::Order(1)));
        assert_eq!(r[0].status, RejectCode::OrderNotFound.as_u16());
        for kind in [
            QueryKind::Positions,
            QueryKind::PositionsIntraday,
            QueryKind::PositionsCosts,
            QueryKind::PositionsDrawdown,
            QueryKind::AccountPnl,
            QueryKind::AccountPnlDrawdown,
            QueryKind::OrderPnls(0),
            QueryKind::Targets,
            QueryKind::AccountCash,
        ] {
            let r = s.answer(&q(kind));
            assert_eq!(
                (r.len(), r[0].status, &r[0].body),
                (1, RejectCode::UnsupportedMessage.as_u16(), &QueryBody::Empty),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn the_risk_plan_comes_from_the_view_of_the_accounts_shard() {
        use kunlun_common::market::Market;
        use kunlun_common::position::{Amount, Ccy};
        use kunlun_common::risk::{
            LimitInput, RiskMode, RiskPlan, RiskPlanHeader, RiskPlanMarket, RiskPlanPool, SettingSource,
        };
        use kunlun_common::risk_management::AccountKey;
        use kunlun_risk::RiskConfig;

        // Without a risk engine, and with every market off: 4004.
        let s = service(10, 4096);
        let r = s.answer(&q(QueryKind::RiskPlan));
        assert_eq!((r.len(), r[0].status), (1, RejectCode::UnsupportedMessage.as_u16()));
        let off = crate::risk::RiskViews::new(2, &RiskConfig::with_modes(&[(Market::CnA, RiskMode::Off)]));
        let s = service(10, 4096).with_risk(Some(off));
        assert_eq!(
            s.answer(&q(QueryKind::RiskPlan))[0].status,
            RejectCode::UnsupportedMessage.as_u16()
        );

        let views = crate::risk::RiskViews::new(2, &RiskConfig::with_modes(&[(Market::CnA, RiskMode::Shadow)]));
        let s = service(10, 4096).with_risk(Some(views.clone()));
        // Before its engine published anything: an empty plan, not ready.
        let parts = s.answer(&q(QueryKind::RiskPlan));
        let QueryBody::RiskPlan(items) = &parts[0].body else {
            panic!("expected a risk plan")
        };
        let empty = RiskPlan::from_items(items.clone()).unwrap();
        assert!(parts[0].is_last && parts[0].status == 0);
        assert_eq!(
            (empty.header.ready, empty.pools.len(), empty.symbols.len()),
            (false, 0, 0)
        );
        assert_eq!(
            empty.markets,
            [RiskPlanMarket {
                market: Market::CnA,
                mode: RiskMode::Shadow,
                ready: false
            }],
            "the configured market, waiting"
        );

        let day = "2026-11-10".parse().unwrap();
        let header = RiskPlanHeader {
            day: Some(day),
            ready: true,
            synced_us: 7,
            version: 3,
        };
        let amt = |s: &str| s.parse::<Amount>().unwrap();
        let pool = RiskPlanPool {
            ccy: Ccy::CNY,
            base_cash: amt("1000000"),
            adj_margin: Amount::ZERO,
            adj_funding: Amount::ZERO,
            limit_input: LimitInput::Pct { bp: 5000 },
            limit: amt("500000"),
            used: amt("168800"),
            remaining: amt("331200"),
            source: SettingSource::Manager,
            set_us: 9,
            clamped: false,
            markets: vec![Market::CnA],
        };
        let markets = vec![RiskPlanMarket {
            market: Market::CnA,
            mode: RiskMode::Shadow,
            ready: true,
        }];
        let plan = RiskPlan {
            header,
            markets: markets.clone(),
            pools: vec![pool],
            symbols: Vec::new(),
        };
        let shard = views.shard_of(&fa(1));
        let mut st = crate::risk::ShardState::initial(true);
        st.header = RiskPlanHeader { version: 0, ..header };
        st.markets = markets;
        st.plans.insert(AccountKey::from(&fa(1)), Arc::new(plan.clone()));
        views.shard(shard).store(st);
        let parts = s.answer(&q(QueryKind::RiskPlan));
        let items: Vec<_> = parts
            .iter()
            .flat_map(|p| match &p.body {
                QueryBody::RiskPlan(v) => v.clone(),
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert!(parts.last().unwrap().is_last && parts.iter().all(|p| p.request_id == 9));
        assert_eq!(RiskPlan::from_items(items).unwrap(), plan);
    }

    #[test]
    fn the_tasks_come_from_the_applied_view() {
        use crate::directory::tests::{judged, task, trading};
        use kunlun_common::task::{PrevGoals, TaskStatus, Tasks};

        // Without directory views, and before the first view: 4004.
        let s = service(10, 4096);
        let r = s.answer(&q(QueryKind::Tasks));
        assert_eq!(
            (r.len(), r[0].status, &r[0].body),
            (1, RejectCode::UnsupportedMessage.as_u16(), &QueryBody::Empty)
        );
        let book = TaskBook::new();
        let s = service(10, 4096).with_tasks(Some(book.clone()));
        assert_eq!(
            s.answer(&q(QueryKind::Tasks))[0].status,
            RejectCode::UnsupportedMessage.as_u16()
        );

        let mut revised = judged(task(12, 3, TaskStatus::InProgress), "2026-11-12");
        revised.prev = Some(PrevGoals {
            rev: 2,
            goals: task(12, 2, TaskStatus::InProgress).goals,
            deadline: "2026-11-13".parse().unwrap(),
        });
        revised.substantive = true;
        let mine = vec![revised, task(15, 1, TaskStatus::Missed)];
        book.apply(
            8,
            1_008,
            &[
                trading(&fa(1).to_string(), mine.clone()),
                trading(&fa(2).to_string(), vec![task(16, 1, TaskStatus::InProgress)]),
            ],
        );
        let parts = s.answer(&q(QueryKind::Tasks));
        assert!(parts.last().unwrap().is_last && parts.iter().all(|p| p.request_id == 9 && p.status == 0));
        let items: Vec<_> = parts
            .iter()
            .flat_map(|p| match &p.body {
                QueryBody::Tasks(v) => v.clone(),
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        let tasks = Tasks::from_items(items).unwrap();
        assert_eq!(
            (
                tasks.header.generation,
                tasks.header.published_us,
                tasks.header.last_eval_day
            ),
            (8, 1_008, Some("2026-11-12".parse().unwrap()))
        );
        assert_eq!(tasks.entries, mine, "the account's own tasks, previous goals included");

        // An account without tasks: the header alone.
        let other = Query {
            full_account: fa(3),
            request_id: 4,
            kind: QueryKind::Tasks,
        };
        let parts = s.answer(&other);
        let QueryBody::Tasks(items) = &parts[0].body else {
            panic!("expected tasks")
        };
        let tasks = Tasks::from_items(items.clone()).unwrap();
        assert_eq!((parts.len(), tasks.header.generation, tasks.entries.len()), (1, 8, 0));
    }

    #[test]
    fn orders_are_chunked_by_count() {
        let s = service(2, 4096);
        for i in 1..=5 {
            s.cache.insert_new(sample(i, &format!("c{i}")));
        }
        let r = s.answer(&q(QueryKind::Orders));
        assert_eq!(r.len(), 3);
        assert!(r[2].is_last && !r[0].is_last);
        let r = s.answer(&q(QueryKind::Order(3)));
        match &r[0].body {
            QueryBody::Orders(v) => assert_eq!(v[0].order_id, 3),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn the_order_item_estimate_covers_the_largest_snapshot() {
        use kunlun_common::market::Price;
        use kunlun_common::wire::client::Downstream;
        use kunlun_common::wire::codec::{MAX_CLIENT_ORDER_ID_LEN, MAX_SYMBOL_LEN};
        let mut rec = sample(u64::MAX, &"N".repeat(MAX_CLIENT_ORDER_ID_LEN));
        rec.symbol = "X".repeat(MAX_SYMBOL_LEN);
        rec.avg_px = Some(Price::new(i64::MAX, 18).unwrap());
        let resp = QueryResponse {
            request_id: 1,
            is_last: true,
            status: 0,
            body: QueryBody::Orders(vec![rec.snapshot()]),
        };
        let item = Downstream::QueryResponse(resp).encode_payload().unwrap().len() - 12;
        assert!(item <= ORDER_ITEM_BYTES, "{item} bytes");
    }

    #[test]
    fn replies_since_seq_and_time_are_chunked_by_bytes() {
        let s = service(100, 1024);
        for seq in 1..=6u64 {
            s.replies.push(CachedReply {
                reply_seq: seq,
                recv_us: seq * 10,
                order_id: 1,
                dedup_key: seq,
                day: 1,
                full_account: fa(1),
                fix: Bytes::from(vec![b'x'; 400]),
            });
        }
        let r = s.answer(&q(QueryKind::RepliesSinceSeq(2)));
        let total: usize = r
            .iter()
            .map(|p| match &p.body {
                QueryBody::Replies(v) => v.len(),
                _ => 0,
            })
            .sum();
        assert_eq!(total, 4);
        assert_eq!(r.len(), 2);
        let r = s.answer(&q(QueryKind::RepliesSinceUs(55)));
        match &r[0].body {
            QueryBody::Replies(v) => assert_eq!(v.iter().map(|x| x.reply_seq).collect::<Vec<_>>(), vec![6]),
            other => panic!("unexpected {other:?}"),
        }
    }
}
