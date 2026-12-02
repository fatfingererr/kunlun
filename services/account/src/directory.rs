//! The `trading` view of kunlun-system's directory (K7, `[directory] enabled`).
//!
//! | Step | What |
//! |---|---|
//! | Start | the last-applied file (`[directory] last_applied`) replaces the `clients.toml` data when it exists |
//! | Subscribe | `subscribe_directory` for `trading` on the `[system]` connection, again after every reconnect ([`kunlun_common::directory::consumer`]) |
//! | Apply | every account of the view becomes a client record (status, markets, name); the order gate's records are replaced at once; with a risk engine, the publication may make a new risk day due ([`DayTracker::observe`]); the accounts' tasks replace those of the [`TaskBook`]; then every shard receives the view ([`ShardMessage::Directory`], the engines' `on_directory`) |
//! | Refuse | a view whose records do not load is refused and the previous one stays in use |
//!
//! Accounts that were not in the client data at start reach their shard by the hash of the
//! account (the dispatcher's hash fallback), the same shard the start-up table would give them.
//!
//! # Tasks
//!
//! The [`TaskBook`] keeps the `tasks` of every account of the applied view and answers query
//! kind 11 ([`TaskBook::tasks`]). Applying a view compares every account's tasks with those of
//! the previous view by [`TaskEntry::fingerprint`] (task, revision, status, day of the newest
//! judgement): a task added, revised, judged, turned final or gone makes the account's sessions
//! receive notification kind 7 ([`TaskChanged`]) naming the tasks concerned, once the book sends
//! through a downlink ([`TaskBook::notify_through`]). The view restored from the last-applied
//! file at start fills the book before any session exists and notifies no one; the next view
//! is compared with it.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use arc_swap::ArcSwapOption;
use kunlun_common::account_id::FullAccount;
use kunlun_common::customer::{FileClientRepository, SwappableClients};
use kunlun_common::directory::consumer::{self, ApplyView, ConsumerSettings, ViewConsumer};
use kunlun_common::directory::{DirectoryPush, DirectoryView, TradingEntry, TxnResult, ViewData};
use kunlun_common::risk_management::{DirectoryUpdate, Dispatcher, ShardMessage};
use kunlun_common::system_redundant_client::SystemClient;
use kunlun_common::task::{changed_task_ids, TaskChanged, TaskEntry, Tasks, TasksHeader};
use tracing::info;

use crate::config::{AccountConfig, SERVICE_NAME};
use crate::link::Downlink;
use crate::risk::DayTracker;

/// The tasks of one applied `trading` view.
struct TaskShelf {
    generation: u64,
    published_us: i64,
    accounts: HashMap<FullAccount, Arc<[TaskEntry]>>,
}

/// The tasks of every account of the applied `trading` view.
#[derive(Default)]
pub struct TaskBook {
    shelf: ArcSwapOption<TaskShelf>,
    downlink: OnceLock<Arc<Downlink>>,
}

/// The tasks of one account that changed between two views.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskChange {
    /// Account.
    pub account: FullAccount,
    /// The tasks concerned, ascending.
    pub ids: Vec<u64>,
}

impl TaskBook {
    /// An empty book: no view applied.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Changes found from now on go to the accounts' sessions through `downlink` as notification
    /// kind 7. Only the first downlink installed is used.
    pub fn notify_through(&self, downlink: Arc<Downlink>) {
        let _ = self.downlink.set(downlink);
    }

    /// Replace the tasks with those of `entries` (view `generation` published at `published_us`)
    /// and return the accounts whose tasks changed, by account. With a downlink installed, each
    /// of them is notified.
    pub fn apply(&self, generation: u64, published_us: i64, entries: &[TradingEntry]) -> Vec<TaskChange> {
        let accounts: HashMap<FullAccount, Arc<[TaskEntry]>> = entries
            .iter()
            .filter(|e| !e.tasks.is_empty())
            .map(|e| (e.full_account, Arc::from(e.tasks.as_slice())))
            .collect();
        let after = Arc::new(TaskShelf {
            generation,
            published_us,
            accounts,
        });
        let before = self.shelf.swap(Some(after.clone()));
        let empty = HashMap::new();
        let before = before.as_ref().map_or(&empty, |s| &s.accounts);
        let names: BTreeSet<&FullAccount> = before.keys().chain(after.accounts.keys()).collect();
        let changes: Vec<TaskChange> = names
            .into_iter()
            .filter_map(|fa| {
                let ids = changed_task_ids(tasks_of(before, fa), tasks_of(&after.accounts, fa));
                (!ids.is_empty()).then_some(TaskChange { account: *fa, ids })
            })
            .collect();
        if let Some(down) = self.downlink.get() {
            for c in &changes {
                down.task_changed(
                    c.account,
                    &TaskChanged {
                        generation,
                        ids: c.ids.clone(),
                    },
                );
            }
        }
        if !changes.is_empty() {
            let tasks: usize = changes.iter().map(|c| c.ids.len()).sum();
            info!(
                "account.tasks: changed gen={generation} accounts={} tasks={tasks} notified={}",
                changes.len(),
                self.downlink.get().is_some()
            );
        }
        changes
    }

    /// The tasks of `fa` with the header of the view they come from; `None` before any view.
    pub fn tasks(&self, fa: &FullAccount) -> Option<Tasks> {
        let shelf = self.shelf.load_full()?;
        let entries: Vec<TaskEntry> = shelf.accounts.get(fa).map_or_else(Vec::new, |l| l.to_vec());
        let last_eval_day = entries.iter().filter_map(|e| e.last_eval.as_ref().map(|v| v.day)).max();
        Some(Tasks {
            header: TasksHeader {
                generation: shelf.generation,
                published_us: shelf.published_us,
                last_eval_day,
            },
            entries,
        })
    }

    /// Generation of the applied view; `None` before any view.
    pub fn generation(&self) -> Option<u64> {
        self.shelf.load().as_ref().map(|s| s.generation)
    }
}

/// The tasks of `fa` in `accounts`; none when it has no entry.
fn tasks_of<'a>(accounts: &'a HashMap<FullAccount, Arc<[TaskEntry]>>, fa: &FullAccount) -> &'a [TaskEntry] {
    accounts.get(fa).map_or(&[][..], |l| &l[..])
}

/// Applies `trading` views.
pub struct TradingView {
    clients: Arc<SwappableClients>,
    dispatcher: Arc<Dispatcher>,
    days: Option<Arc<DayTracker>>,
    tasks: Option<Arc<TaskBook>>,
}

impl TradingView {
    /// Applies into `clients` and tells the shards of `dispatcher`.
    pub fn new(clients: Arc<SwappableClients>, dispatcher: Arc<Dispatcher>) -> Self {
        Self {
            clients,
            dispatcher,
            days: None,
            tasks: None,
        }
    }

    /// Every applied publication also goes to `days`, before the shards receive it.
    pub fn with_risk_days(mut self, days: Option<Arc<DayTracker>>) -> Self {
        self.days = days;
        self
    }

    /// Every applied publication also replaces the tasks of `tasks`, before the shards receive it.
    pub fn with_tasks(mut self, tasks: Option<Arc<TaskBook>>) -> Self {
        self.tasks = tasks;
        self
    }
}

impl ApplyView for TradingView {
    fn apply(&self, push: &DirectoryPush) -> Result<Vec<TxnResult>, String> {
        let ViewData::Trading(entries) = &push.data else {
            return Err(format!("view {} is not trading", push.manifest.view.as_str()));
        };
        let records = entries.iter().map(|e| e.to_client_record()).collect();
        let settings = self.clients.current().settings().clone();
        let repo = FileClientRepository::from_records(records, settings).map_err(|e| e.to_string())?;
        self.clients.replace(repo);
        if let Some(days) = &self.days {
            days.observe(&push.manifest);
        }
        if let Some(tasks) = &self.tasks {
            tasks.apply(push.manifest.generation, push.manifest.published_us, entries);
        }
        let update = Arc::new(DirectoryUpdate {
            generation: push.manifest.generation,
            entries: entries.clone(),
        });
        self.dispatcher.broadcast(|| ShardMessage::Directory(update.clone()));
        info!(
            "account.directory: applied gen={} accounts={}",
            push.manifest.generation,
            entries.len()
        );
        Ok(Vec::new())
    }
}

/// The consumer of the `trading` view; [`ViewConsumer::restore`] before the order gate opens,
/// then [`subscribe`] once the system connection exists. With `days`, applied publications tell
/// the risk engines which risk day is due; with `tasks`, they fill the task book.
pub fn consumer(
    cfg: &AccountConfig,
    clients: Arc<SwappableClients>,
    dispatcher: Arc<Dispatcher>,
    days: Option<Arc<DayTracker>>,
    tasks: Option<Arc<TaskBook>>,
) -> Arc<ViewConsumer> {
    let settings = ConsumerSettings {
        service: SERVICE_NAME.into(),
        view: DirectoryView::Trading,
        last_applied: cfg.directory_last_applied(),
        request_timeout: Duration::from_millis(cfg.system.request_timeout_ms.max(100)),
        retry_interval: Duration::from_millis(cfg.system.retry_interval_ms.max(50)),
    };
    ViewConsumer::new(
        settings,
        Arc::new(
            TradingView::new(clients, dispatcher)
                .with_risk_days(days)
                .with_tasks(tasks),
        ),
    )
}

/// Keeps the subscription at kunlun-system.
pub fn subscribe(system: Arc<SystemClient>, view: Arc<ViewConsumer>) -> tokio::task::JoinHandle<()> {
    consumer::spawn(system, view)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use kunlun_common::customer::{AccountStatus, ClientRepository};
    use kunlun_common::directory::{PublicationHeader, PublishReason, TradingEntry};
    use kunlun_common::market::Market;
    use kunlun_common::position::{Ccy, MarkKind};
    use kunlun_common::risk_management::AccountKey;
    use kunlun_common::task::{EvalBasis, Goal, GoalChecks, GoalCmp, TaskEval, TaskGoals, TaskStatus};
    use kunlun_common::wire::client::NotificationKind;
    use kunlun_common::wire::link::{DownBody, LinkDown, Target};
    use tokio::sync::mpsc;

    use crate::metrics::Metrics;

    /// Task `task_id` at revision `rev` with `status`: 600519, at least 20,000 shares by
    /// 2026-11-15.
    pub(crate) fn task(task_id: u64, rev: u32, status: TaskStatus) -> TaskEntry {
        TaskEntry {
            task_id,
            rev,
            rev_us: 1_762_913_100_000_000,
            changed: Vec::new(),
            substantive: false,
            market: Market::CnA,
            symbol: "600519".into(),
            symbol_name: Some("贵州茅台".into()),
            ccy: Ccy::CNY,
            goals: TaskGoals {
                qty: Some(Goal::new(GoalCmp::Gte, 20_000)),
                ..TaskGoals::default()
            },
            prev: None,
            deadline: "2026-11-15".parse().unwrap(),
            last_trading_day: None,
            note: None,
            status,
            status_rev: rev,
            judged_from: "2026-11-12".parse().unwrap(),
            assigned_us: 1_762_826_520_000_000,
            ended_us: status.is_final().then_some(1_762_992_000_000_000),
            created_by: "mgr_a001".into(),
            last_eval: None,
        }
    }

    /// `entry` judged on `day` (`YYYY-MM-DD`).
    pub(crate) fn judged(mut entry: TaskEntry, day: &str) -> TaskEntry {
        entry.last_eval = Some(TaskEval {
            day: day.parse().unwrap(),
            rev: entry.status_rev,
            at_us: 1_762_905_604_000_000,
            basis: EvalBasis::DayOpen,
            status: entry.status,
            late: false,
            cost_exact: true,
            qty: 12_000,
            value: None,
            avg_cost: None,
            mark: None,
            mark_kind: MarkKind::None,
            mark_ts_us: 0,
            goals: GoalChecks::default(),
        });
        entry
    }

    /// An active A-share account with `tasks`.
    pub(crate) fn trading(account: &str, tasks: Vec<TaskEntry>) -> TradingEntry {
        TradingEntry {
            full_account: account.parse().unwrap(),
            status: AccountStatus::Active,
            markets: vec![Market::CnA],
            name: None,
            risk: None,
            tasks,
        }
    }

    /// Publication `generation` of `entries` for `reason`.
    pub(crate) fn publication(generation: u64, reason: PublishReason, entries: Vec<TradingEntry>) -> DirectoryPush {
        let header = PublicationHeader {
            generation,
            published_us: 1_000 + generation as i64,
            reason,
            base_generation: None,
            ledger_hwm: 0,
            effective_days: BTreeMap::new(),
        };
        DirectoryPush::build(header, ViewData::Trading(entries)).unwrap()
    }

    fn notes(rx: &mut mpsc::Receiver<LinkDown>) -> Vec<(Target, TaskChanged)> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .map(|d| match d.body {
                DownBody::Notification(n) => {
                    assert_eq!((n.kind, n.market), (NotificationKind::TaskChanged as u16, None));
                    (d.target, TaskChanged::parse(&n.text).unwrap())
                }
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    fn view_with_tasks() -> (TradingView, Arc<TaskBook>, mpsc::Receiver<LinkDown>) {
        let clients = Arc::new(SwappableClients::new(FileClientRepository::default(), true));
        let (dispatcher, _shards) = crate::risk::build_shards_with(clients.as_ref(), 1, 64, true);
        let book = TaskBook::new();
        let (down, rx) = Downlink::new(64, Arc::new(Metrics::default()));
        book.notify_through(down);
        (
            TradingView::new(clients, dispatcher).with_tasks(Some(book.clone())),
            book,
            rx,
        )
    }

    #[test]
    fn applied_tasks_are_kept_by_account_and_changes_notify_its_sessions() {
        let (view, book, mut rx) = view_with_tasks();
        let (a1, a2) = ("A0010000001".parse().unwrap(), "A0010000002".parse().unwrap());
        assert!(book.tasks(&a1).is_none(), "no view yet");

        // First view: every account with tasks hears of them.
        let first = vec![
            trading(
                "A0010000001",
                vec![task(12, 1, TaskStatus::InProgress), task(15, 1, TaskStatus::InProgress)],
            ),
            trading("A0010000002", vec![task(12, 1, TaskStatus::InProgress)]),
            trading("A0010000003", vec![]),
        ];
        view.apply(&publication(5, PublishReason::Task, first.clone())).unwrap();
        assert_eq!(
            notes(&mut rx),
            [
                (
                    Target::Account(a1),
                    TaskChanged {
                        generation: 5,
                        ids: vec![12, 15]
                    }
                ),
                (
                    Target::Account(a2),
                    TaskChanged {
                        generation: 5,
                        ids: vec![12]
                    }
                )
            ]
        );
        let t = book.tasks(&a1).unwrap();
        assert_eq!(
            (t.header.generation, t.header.published_us, t.header.last_eval_day),
            (5, 1_005, None)
        );
        assert_eq!(t.entries.iter().map(|e| e.task_id).collect::<Vec<_>>(), [12, 15]);
        let none = book.tasks(&"A0010000003".parse().unwrap()).unwrap();
        assert_eq!(
            (none.header.generation, none.entries.len()),
            (5, 0),
            "an account without tasks: the header alone"
        );
        assert_eq!(book.generation(), Some(5));

        // The same tasks in a later view: nothing to tell.
        view.apply(&publication(6, PublishReason::Manual, first)).unwrap();
        assert!(notes(&mut rx).is_empty());
        assert_eq!(book.tasks(&a1).unwrap().header.generation, 6);

        // Task 12 revised for account 1, judged for account 2; task 15 gone from account 1.
        let note_only = |mut e: TaskEntry| {
            e.note = Some("分三天建仓".into());
            e
        };
        let second = vec![
            trading("A0010000001", vec![task(12, 2, TaskStatus::InProgress)]),
            trading(
                "A0010000002",
                vec![note_only(judged(task(12, 1, TaskStatus::Achieved), "2026-11-13"))],
            ),
        ];
        let changes = book.apply(7, 1_007, &second);
        assert_eq!(
            changes,
            [
                TaskChange {
                    account: a1,
                    ids: vec![12, 15]
                },
                TaskChange {
                    account: a2,
                    ids: vec![12]
                }
            ]
        );
        assert_eq!(
            notes(&mut rx),
            [
                (
                    Target::Account(a1),
                    TaskChanged {
                        generation: 7,
                        ids: vec![12, 15]
                    }
                ),
                (
                    Target::Account(a2),
                    TaskChanged {
                        generation: 7,
                        ids: vec![12]
                    }
                )
            ]
        );
        assert_eq!(
            book.tasks(&a2).unwrap().header.last_eval_day,
            Some("2026-11-13".parse().unwrap())
        );

        // A change outside the fingerprint (the note at the same revision) tells no one, but the
        // book holds it.
        let third = vec![
            trading("A0010000001", vec![task(12, 2, TaskStatus::InProgress)]),
            trading(
                "A0010000002",
                vec![judged(task(12, 1, TaskStatus::Achieved), "2026-11-13")],
            ),
        ];
        assert!(book.apply(8, 1_008, &third).is_empty());
        assert_eq!(book.tasks(&a2).unwrap().entries[0].note, None);

        // An account that leaves the view loses its tasks.
        assert_eq!(
            book.apply(9, 1_009, &third[..1]),
            [TaskChange {
                account: a2,
                ids: vec![12]
            }]
        );
        assert!(book.tasks(&a2).unwrap().entries.is_empty());
        assert_eq!(notes(&mut rx).len(), 1);
    }

    #[test]
    fn views_without_tasks_tell_no_one() {
        let (view, book, mut rx) = view_with_tasks();
        let entries = vec![trading("A0010000001", vec![]), trading("A0010000002", vec![])];
        view.apply(&publication(3, PublishReason::Scheduled, entries.clone()))
            .unwrap();
        view.apply(&publication(4, PublishReason::Risk, entries)).unwrap();
        assert!(notes(&mut rx).is_empty());
        let t = book.tasks(&"A0010000001".parse().unwrap()).unwrap();
        assert_eq!((t.header.generation, t.entries.len()), (4, 0));
    }

    #[test]
    fn a_restart_restores_the_tasks_from_the_last_applied_view() {
        let dir = tempfile::tempdir().unwrap();
        let settings = ConsumerSettings {
            service: SERVICE_NAME.into(),
            view: DirectoryView::Trading,
            last_applied: dir.path().join("directory").join("trading.json"),
            request_timeout: Duration::from_millis(100),
            retry_interval: Duration::from_millis(50),
        };
        let push = publication(
            11,
            PublishReason::Task,
            vec![trading(
                "A0010000001",
                vec![judged(task(12, 3, TaskStatus::InProgress), "2026-11-12")],
            )],
        );
        consumer::save_last_applied(&settings.last_applied, &push).unwrap();

        // The restored view fills the book before any downlink exists: nobody is told.
        let clients = Arc::new(SwappableClients::new(FileClientRepository::default(), true));
        let (dispatcher, _shards) = crate::risk::build_shards_with(clients.as_ref(), 1, 64, true);
        let book = TaskBook::new();
        let view = ViewConsumer::new(
            settings,
            Arc::new(TradingView::new(clients, dispatcher).with_tasks(Some(book.clone()))),
        );
        assert_eq!(view.restore(), Some(11));
        let a1 = "A0010000001".parse().unwrap();
        let t = book.tasks(&a1).unwrap();
        assert_eq!(
            (t.header.generation, t.header.published_us, t.entries),
            (11, 1_011, push_tasks(&push))
        );
        let (down, mut rx) = Downlink::new(16, Arc::new(Metrics::default()));
        book.notify_through(down);
        assert!(notes(&mut rx).is_empty());

        // The next view is compared with the restored one.
        let next = publication(
            12,
            PublishReason::Task,
            vec![trading(
                "A0010000001",
                vec![
                    judged(task(12, 3, TaskStatus::InProgress), "2026-11-12"),
                    task(20, 1, TaskStatus::InProgress),
                ],
            )],
        );
        let ack = view.handle(&next.encode().unwrap());
        assert_eq!(
            (ack.generation, ack.status),
            (12, kunlun_common::directory::AckStatus::Applied),
            "{:?}",
            ack.detail
        );
        assert_eq!(
            notes(&mut rx),
            [(
                Target::Account(a1),
                TaskChanged {
                    generation: 12,
                    ids: vec![20]
                }
            )]
        );
    }

    fn push_tasks(push: &DirectoryPush) -> Vec<TaskEntry> {
        let ViewData::Trading(entries) = &push.data else {
            unreachable!()
        };
        entries[0].tasks.clone()
    }

    #[test]
    fn a_publication_replaces_the_gate_data_and_reaches_every_shard() {
        let clients = Arc::new(SwappableClients::new(
            FileClientRepository::from_toml_str("[[client]]\nfull_account = \"A0010000001\"\nmarkets = [\"fx\"]\n")
                .unwrap(),
            true,
        ));
        let (dispatcher, shards) = crate::risk::build_shards_with(clients.as_ref(), 2, 8, true);
        // A new account routes to its shard without a restart.
        assert!(dispatcher.route_shard(&AccountKey::new("B001", "0000001")).is_some());
        let view = TradingView::new(clients.clone(), dispatcher);
        let header = PublicationHeader {
            generation: 4,
            published_us: 1,
            reason: PublishReason::Manual,
            base_generation: None,
            ledger_hwm: 0,
            effective_days: BTreeMap::new(),
        };
        let entries = vec![TradingEntry {
            full_account: "B0010000001".parse().unwrap(),
            status: AccountStatus::Active,
            markets: vec![Market::CnA],
            name: None,
            risk: None,
            tasks: Vec::new(),
        }];
        view.apply(&DirectoryPush::build(header, ViewData::Trading(entries)).unwrap())
            .unwrap();
        assert!(clients.can_trade(&"B0010000001".parse().unwrap(), Market::CnA));
        assert!(
            clients.get(&"A0010000001".parse().unwrap()).is_none(),
            "the publication replaces clients.toml"
        );
        for s in shards {
            match s.rx.try_recv() {
                Ok(ShardMessage::Directory(u)) => assert_eq!((u.generation, u.entries.len()), (4, 1)),
                _ => panic!("every shard receives the view"),
            }
        }
    }

    #[test]
    fn a_scheduled_publication_makes_its_risk_day_due() {
        let clients = Arc::new(SwappableClients::new(FileClientRepository::default(), true));
        let (dispatcher, _shards) = crate::risk::build_shards_with(clients.as_ref(), 1, 8, true);
        let days = DayTracker::new(None);
        let view = TradingView::new(clients, dispatcher).with_risk_days(Some(days.clone()));
        // 2026-11-10 08:00 Asia/Shanghai.
        let header = |generation, reason| PublicationHeader {
            generation,
            published_us: 1_794_268_800_000_000,
            reason,
            base_generation: None,
            ledger_hwm: 0,
            effective_days: BTreeMap::new(),
        };
        let entries = vec![TradingEntry {
            full_account: "B0010000001".parse().unwrap(),
            status: AccountStatus::Active,
            markets: vec![Market::CnA],
            name: None,
            risk: None,
            tasks: Vec::new(),
        }];
        view.apply(
            &DirectoryPush::build(header(9, PublishReason::Scheduled), ViewData::Trading(entries.clone())).unwrap(),
        )
        .unwrap();
        let due = days.due().unwrap();
        assert_eq!(
            (due.day.to_string(), due.generation, due.provisional),
            ("2026-11-10".to_string(), 9, false)
        );
        view.apply(&DirectoryPush::build(header(10, PublishReason::Risk), ViewData::Trading(entries)).unwrap())
            .unwrap();
        assert_eq!(
            days.due().unwrap().generation,
            9,
            "a risk publication of the same day starts nothing"
        );
    }
}
